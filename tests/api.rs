//! HTTP API с подставным распознавателем: модели и ffmpeg не нужны.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use asr_service::config::Config;
use asr_service::engine::{Error, Recognizer, Request, Transcript, Word};
use asr_service::server::router;
use axum::Router;
use axum::body::Body;
use axum::http::{Request as Http, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

#[derive(Default)]
struct Fake {
    delay: Duration,
    running: AtomicUsize,
    peak: AtomicUsize,
    done: AtomicUsize,
    cancelled: AtomicUsize,
}

impl Recognizer for Fake {
    fn languages(&self) -> Vec<String> {
        vec!["ru".into(), "uz-Latn".into()]
    }
    fn resolve(&self, l: &str) -> Result<String, Error> {
        if l == "ru" { Ok(l.into()) } else { Err(Error::BadRequest("нет такого языка".into())) }
    }
    fn transcribe(&self, path: &Path, req: &Request, cancel: &AtomicBool) -> Result<Transcript, Error> {
        let data = std::fs::read(path).unwrap();
        if data == b"panic" {
            panic!("проверка");
        }
        if data == b"broken" {
            return Err(Error::BadRequest("не аудио".into()));
        }
        let n = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        let until = std::time::Instant::now() + self.delay;
        while std::time::Instant::now() < until && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.running.fetch_sub(1, Ordering::SeqCst);
        if cancel.load(Ordering::SeqCst) {
            self.cancelled.fetch_add(1, Ordering::SeqCst);
            return Err(Error::Cancelled);
        }
        self.done.fetch_add(1, Ordering::SeqCst);
        let word = if req.prompt.is_empty() { "Привет.".into() } else { req.prompt.clone() };
        Ok(Transcript {
            language: Some(req.language.clone().unwrap_or("uz-Latn".into())),
            language_probability: req.language.is_none().then_some(0.4),
            language_uncertain: req.language.is_none(),
            duration: 1.0,
            words: vec![Word { word, start: 0.0, end: 0.5 }],
            processing_seconds: 0.0,
        })
    }
}

fn config(vars: &'static [(&str, &str)]) -> Config {
    Config::from_lookup(|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())).unwrap()
}

fn form(file: Option<&[u8]>, fields: &[(&str, &str)]) -> Http<Body> {
    let mut b = Vec::new();
    for (k, v) in fields {
        b.extend(format!("--XX\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").bytes());
    }
    if let Some(f) = file {
        b.extend(b"--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\n");
        b.extend(f);
        b.extend(b"\r\n");
    }
    b.extend(b"--XX--\r\n");
    Http::post("/v1/audio/transcriptions").header("content-type", "multipart/form-data; boundary=XX").body(Body::from(b)).unwrap()
}

async fn send(app: &Router, r: Http<Body>) -> (StatusCode, String) {
    let r = app.clone().oneshot(r).await.unwrap();
    let s = r.status();
    (s, String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

#[tokio::test]
async fn formats_and_fields() {
    let app = router(Arc::new(Fake::default()), config(&[]));
    let (s, b) = send(&app, form(Some(b"x"), &[("model", "whisper-1")])).await;
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!((s, &v["text"], &v["language_uncertain"]), (StatusCode::OK, &"Привет.".into(), &true.into()));

    let (_, b) = send(&app, form(Some(b"x"), &[("language", "ru"), ("prompt", "Sentry"), ("response_format", "verbose_json")])).await;
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!((&v["language"], &v["segments"][0]["text"]), (&"ru".into(), &"Sentry".into()));

    let (_, b) = send(&app, form(Some(b"x"), &[("language", "auto"), ("response_format", "text")])).await;
    assert_eq!(b, "Привет.\n");
}

#[tokio::test]
async fn bad_requests() {
    let app = router(Arc::new(Fake::default()), config(&[]));
    for r in [
        form(None, &[]),
        form(Some(b""), &[]),
        form(Some(b"broken"), &[]),
        form(Some(b"x"), &[("language", "xx")]),
        form(Some(b"x"), &[("response_format", "xml")]),
        form(Some(b"x"), &[("stream", "true")]),
        Http::post("/v1/audio/transcriptions").body(Body::empty()).unwrap(),
    ] {
        let (s, b) = send(&app, r).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert!(serde_json::from_str::<Value>(&b).unwrap()["error"]["message"].is_string());
    }
}

#[tokio::test]
async fn upload_limit() {
    let app = router(Arc::new(Fake::default()), config(&[("ASR_MAX_UPLOAD_MB", "1")]));
    let (s, _) = send(&app, form(Some(&vec![1; 2 << 20]), &[])).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn token() {
    let app = router(Arc::new(Fake::default()), config(&[("ASR_TOKEN", "secret")]));
    let with = |t: &str| {
        let mut r = form(Some(b"x"), &[]);
        r.headers_mut().insert("authorization", t.parse().unwrap());
        r
    };
    assert_eq!(send(&app, form(Some(b"x"), &[])).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&app, with("Bearer secreT")).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&app, with("Bearer secret")).await.0, StatusCode::OK);
    assert_eq!(send(&app, Http::get("/health").body(Body::empty()).unwrap()).await.0, StatusCode::OK);
    assert_eq!(send(&app, Http::get("/v1/models").body(Body::empty()).unwrap()).await.0, StatusCode::UNAUTHORIZED);
}

/// 1 выполняется, 1 ждёт, остальные получают 503; после этого места снова свободны.
#[tokio::test(flavor = "multi_thread")]
async fn queue_is_bounded() {
    let fake = Arc::new(Fake { delay: Duration::from_millis(300), ..Default::default() });
    let app = router(fake.clone(), config(&[("ASR_WORKERS", "1"), ("ASR_QUEUE", "1")]));
    let tasks: Vec<_> = (0..5)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move { send(&app, form(Some(b"x"), &[])).await.0 })
        })
        .collect();
    let mut codes = Vec::new();
    for t in tasks {
        codes.push(t.await.unwrap());
    }
    assert_eq!(codes.iter().filter(|c| **c == StatusCode::OK).count(), 2, "{codes:?}");
    assert_eq!(codes.iter().filter(|c| **c == StatusCode::SERVICE_UNAVAILABLE).count(), 3, "{codes:?}");
    assert_eq!(fake.peak.load(Ordering::SeqCst), 1);
    assert_eq!(send(&app, form(Some(b"x"), &[])).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_cancels_and_frees_the_slot() {
    let fake = Arc::new(Fake { delay: Duration::from_secs(20), ..Default::default() });
    let app = router(fake.clone(), config(&[("ASR_WORKERS", "1"), ("ASR_QUEUE", "0")]));
    let gone = tokio::time::timeout(Duration::from_millis(300), send(&app, form(Some(b"x"), &[]))).await;
    assert!(gone.is_err());
    for _ in 0..100 {
        let (_, b) = send(&app, Http::get("/health").body(Body::empty()).unwrap()).await;
        if serde_json::from_str::<Value>(&b).unwrap()["running"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(fake.done.load(Ordering::SeqCst), 0);
    assert_eq!(send(&app, form(Some(b"broken"), &[])).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn panic_does_not_break_the_service() {
    let app = router(Arc::new(Fake::default()), config(&[("ASR_WORKERS", "1"), ("ASR_QUEUE", "0")]));
    let (s, b) = send(&app, form(Some(b"panic"), &[])).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!b.contains("проверка"));
    assert_eq!(send(&app, form(Some(b"x"), &[])).await.0, StatusCode::OK);
}

/// На настоящем соединении отказ должен дойти до клиента, хотя тот ещё передаёт файл.
#[tokio::test(flavor = "multi_thread")]
async fn early_errors_reach_the_client() {
    use std::io::{Read, Write};
    let app = router(Arc::new(Fake::default()), config(&[("ASR_TOKEN", "secret")]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    for (token, language, code) in [("wrong", "ru", "401"), ("secret", "xx", "400")] {
        let answer = tokio::task::spawn_blocking(move || {
            let mut body = format!("--XX\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{language}\r\n--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\n").into_bytes();
            body.extend(vec![1u8; 20 << 20]);
            body.extend(b"\r\n--XX--\r\n");
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            write!(s, "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: multipart/form-data; boundary=XX\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
            s.write_all(&body).unwrap();
            let mut r = String::new();
            s.read_to_string(&mut r).unwrap();
            r
        })
        .await
        .unwrap();
        assert!(answer.starts_with(&format!("HTTP/1.1 {code}")), "{answer}");
    }
}
