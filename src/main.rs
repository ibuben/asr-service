use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use asr_service::config::Config;
use asr_service::engine::{Engine, Recognizer, Request};
use asr_service::output::{Format, render};
use asr_service::server;

const USAGE: &str = "\
asr serve                                запустить HTTP API
asr transcribe [параметры] <файл>...     распознать файлы
    -l, --language <код>    ru, en, uk, uz, uz-Latn, uz-Cyrl... (по умолчанию определяется)
    -f, --format <формат>   text (по умолчанию), json, verbose_json, srt, vtt
    -p, --prompt <слова>    термины и имена через запятую
asr healthcheck                          проверить запущенный сервис

Настройки берутся из переменных ASR_*: см. README.md";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("serve") => serve(),
        Some("transcribe") => transcribe(&args[1..]),
        Some("healthcheck") => healthcheck(),
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn transcribe(args: &[String]) -> Result<(), String> {
    let (mut req, mut format, mut files) = (Request::default(), Format::Text, Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a}: нужно значение"));
        match a.as_str() {
            "-l" | "--language" => req.language = Some(value()?).filter(|l| l != "auto"),
            "-p" | "--prompt" => req.prompt = value()?,
            "-f" | "--format" => {
                let v = value()?;
                format = Format::parse(&v).ok_or_else(|| format!("неизвестный формат {v}"))?;
            }
            f if f.starts_with('-') => return Err(format!("неизвестный параметр {f}\n\n{USAGE}")),
            _ => files.push(a),
        }
    }
    if files.is_empty() {
        return Err(USAGE.into());
    }
    let engine = Engine::load(&Config::from_env()?)?;
    let mut failed = 0;
    for f in files {
        match engine.transcribe(Path::new(f), &req, &AtomicBool::new(false)) {
            Ok(t) => {
                eprintln!(
                    "{f}: язык {}{}{}, {:.1} с за {:.2} с",
                    t.language.as_deref().unwrap_or("не определён (нет речи)"),
                    t.language_probability.map_or(String::new(), |p| format!(", p={p:.2}")),
                    if t.language_uncertain { " (неуверенно)" } else { "" },
                    t.duration,
                    t.processing_seconds
                );
                println!("{}", render(&t, format).trim_end());
            }
            Err(e) => {
                eprintln!("{f}: {e}");
                failed += 1;
            }
        }
    }
    if failed > 0 { Err(format!("не распознано файлов: {failed}")) } else { Ok(()) }
}

fn serve() -> Result<(), String> {
    let cfg = Config::from_env()?;
    let engine = Arc::new(Engine::load(&cfg)?);
    let addr = (cfg.host.clone(), cfg.port);
    if cfg.token.is_none() {
        eprintln!("внимание: ASR_TOKEN не задан, API открыт всем, кому доступен порт");
    }
    eprintln!("языки: {}; распознаваний одновременно: {}, в очереди до {}", engine.languages().join(", "), cfg.workers, cfg.queue);
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind(&addr).await.map_err(|e| format!("{}:{}: {e}", addr.0, addr.1))?;
        eprintln!("слушаю http://{}:{}", addr.0, addr.1);
        axum::serve(listener, server::router(engine, cfg)).with_graceful_shutdown(stop()).await.map_err(|e| e.to_string())
    })
}

async fn stop() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
        tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    ctrl_c.await;
    eprintln!("останавливаюсь: завершаю принятые запросы");
}

fn healthcheck() -> Result<(), String> {
    let port = Config::from_env()?.port;
    let check = || -> std::io::Result<String> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port))?;
        s.set_read_timeout(Some(Duration::from_secs(3)))?;
        s.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut r = String::new();
        s.read_to_string(&mut r)?;
        Ok(r)
    };
    match check() {
        Ok(r) if r.starts_with("HTTP/1.1 200") => Ok(()),
        Ok(_) => Err("сервис ответил ошибкой".into()),
        Err(e) => Err(format!("сервис не отвечает: {e}")),
    }
}
