//! HTTP API в формате OpenAI: POST /v1/audio/transcriptions, GET /v1/models, GET /health.

use std::io::Write;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::multipart::{Multipart, MultipartError};
use axum::extract::{DefaultBodyLimit, FromRequest, Request as HttpRequest, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_core::Stream;
use serde_json::json;
use tempfile::NamedTempFile;
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::engine::{Error, Recognizer, Request};
use crate::output::{Format, render};

const MODEL_ID: &str = "tinyasr";

#[derive(Clone)]
struct App {
    engine: Arc<dyn Recognizer>,
    cfg: Arc<Config>,
    /// Все принятые запросы: выполняемые и ждущие.
    slots: Arc<Semaphore>,
    /// Выполняемые.
    workers: Arc<Semaphore>,
}

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let kind = if self.0.is_server_error() { "server_error" } else { "invalid_request_error" };
        let mut r = (self.0, axum::Json(json!({ "error": { "message": self.1, "type": kind } }))).into_response();
        if self.0 == StatusCode::SERVICE_UNAVAILABLE {
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        }
        r
    }
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.into())
}

fn internal(context: &str, e: impl std::fmt::Display) -> ApiError {
    eprintln!("ошибка: {context}: {e}");
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "внутренняя ошибка".into())
}

impl From<MultipartError> for ApiError {
    fn from(e: MultipartError) -> ApiError {
        match e.status() {
            StatusCode::PAYLOAD_TOO_LARGE => ApiError(StatusCode::PAYLOAD_TOO_LARGE, "файл слишком большой".into()),
            s => ApiError(s, "повреждённое тело multipart/form-data".into()),
        }
    }
}

pub fn router(engine: Arc<dyn Recognizer>, cfg: Config) -> Router {
    let limit = cfg.max_upload_bytes;
    let app = App {
        engine,
        slots: Arc::new(Semaphore::new(cfg.workers + cfg.queue)),
        workers: Arc::new(Semaphore::new(cfg.workers)),
        cfg: Arc::new(cfg),
    };
    Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(models))
        .route("/v1/audio/transcriptions", post(transcriptions))
        .layer(DefaultBodyLimit::max(limit))
        .with_state(app)
}

fn authorize(app: &App, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(token) = &app.cfg.token else { return Ok(()) };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map_or("", |(_, t)| t.trim());
    // сравнение за постоянное время
    let same = given.len() == token.len() && given.bytes().zip(token.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0;
    if same { Ok(()) } else { Err(ApiError(StatusCode::UNAUTHORIZED, "неверный или отсутствующий токен".into())) }
}

async fn health(State(app): State<App>) -> impl IntoResponse {
    let running = app.cfg.workers - app.workers.available_permits();
    let accepted = app.cfg.workers + app.cfg.queue - app.slots.available_permits();
    axum::Json(json!({
        "status": "ok",
        "languages": app.engine.languages(),
        "auto_languages": app.cfg.auto_languages,
        "running": running,
        "waiting": accepted.saturating_sub(running),
    }))
}

async fn models(State(app): State<App>, headers: HeaderMap) -> Result<Response, ApiError> {
    authorize(&app, &headers)?;
    Ok(axum::Json(json!({ "object": "list", "data": [{ "id": MODEL_ID, "object": "model", "owned_by": "local" }] })).into_response())
}

/// Клиент ушёл - обработчик отброшен - распознавание останавливается.
struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Дочитать и выбросить тело. Если закрыть соединение раньше, клиент увидит обрыв, а не код ошибки.
async fn drain(app: &App, http: HttpRequest) {
    let mut body = http.into_body().into_data_stream();
    let mut left = app.cfg.max_upload_bytes;
    let read = async {
        while let Some(Ok(chunk)) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_next(cx)).await {
            left = left.saturating_sub(chunk.len());
            if left == 0 {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(30), read).await;
}

async fn transcriptions(State(app): State<App>, http: HttpRequest) -> Result<Response, ApiError> {
    if let Err(e) = authorize(&app, http.headers()) {
        drain(&app, http).await;
        return Err(e);
    }
    let Ok(slot) = app.slots.clone().try_acquire_owned() else {
        drain(&app, http).await;
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "очередь заполнена, повторите позже".into()));
    };

    let (file, req, format) = tokio::time::timeout(app.cfg.upload_timeout, read_form(&app, http))
        .await
        .map_err(|_| ApiError(StatusCode::REQUEST_TIMEOUT, "файл передаётся слишком долго".into()))??;

    let queued = Instant::now();
    let worker = app.workers.clone().acquire_owned().await.map_err(|e| internal("очередь", e))?;
    let waited = queued.elapsed().as_secs_f32();

    let cancel = Arc::new(AtomicBool::new(false));
    let _guard = CancelOnDrop(cancel.clone());
    let engine = app.engine.clone();
    let result = tokio::task::spawn_blocking(move || {
        // места освобождаются, когда работа действительно закончена, а не когда ушёл клиент
        let _held = (slot, worker);
        engine.transcribe(file.path(), &req, &cancel)
    })
    .await
    .map_err(|e| internal("распознавание", e))?;

    let t = match result {
        Ok(t) => t,
        Err(Error::BadRequest(m)) => return Err(bad(m)),
        Err(e) => return Err(internal("распознавание", e)),
    };
    // текст записи в журнал не пишется
    eprintln!(
        "запись {:.1} с, язык {}{}, ожидание {waited:.2} с, обработка {:.2} с",
        t.duration,
        t.language.as_deref().unwrap_or("нет речи"),
        t.language_probability.map_or(String::new(), |p| format!(" (p={p:.2})")),
        t.processing_seconds,
    );
    Ok(([(header::CONTENT_TYPE, format.content_type())], render(&t, format)).into_response())
}

async fn read_form(app: &App, http: HttpRequest) -> Result<(NamedTempFile, Request, Format), ApiError> {
    let mut form = Multipart::from_request(http, &()).await.map_err(|_| bad("нужно тело multipart/form-data"))?;
    let (mut file, mut req, mut format) = (None, Request::default(), Format::Json);
    // ошибка в поле возвращается после чтения всей формы: см. drain
    let mut wrong: Option<ApiError> = None;
    while let Some(mut field) = form.next_field().await? {
        match field.name().unwrap_or("") {
            "file" => {
                let mut tmp = NamedTempFile::new().map_err(|e| internal("временный файл", e))?;
                let mut size = 0;
                while let Some(chunk) = field.chunk().await? {
                    size += chunk.len();
                    tmp.write_all(&chunk).map_err(|e| internal("временный файл", e))?;
                }
                if size == 0 {
                    wrong.get_or_insert(bad("файл пуст"));
                }
                tmp.flush().map_err(|e| internal("временный файл", e))?;
                file = Some(tmp);
            }
            "language" => {
                let l = field.text().await?;
                let l = l.trim();
                if !l.is_empty() && !l.eq_ignore_ascii_case("auto") {
                    if let Err(e) = app.engine.resolve(l) {
                        wrong.get_or_insert(bad(e.to_string()));
                    }
                    req.language = Some(l.to_string());
                }
            }
            "prompt" => req.prompt = field.text().await?,
            "response_format" => {
                let f = field.text().await?;
                match Format::parse(&f) {
                    Some(f) => format = f,
                    None => {
                        wrong.get_or_insert(bad("response_format: json, text, srt, vtt или verbose_json"));
                    }
                }
            }
            "stream" => {
                if matches!(field.text().await?.trim().to_lowercase().as_str(), "true" | "1") {
                    wrong.get_or_insert(bad("stream=true не поддерживается"));
                }
            }
            // model, temperature, timestamp_granularities[] и прочее не влияют на результат
            _ => {}
        }
    }
    if let Some(e) = wrong {
        return Err(e);
    }
    Ok((file.ok_or_else(|| bad("нет поля file"))?, req, format))
}
