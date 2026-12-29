//! Настройки из переменных окружения.

use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// Bearer-токен; None: без авторизации.
    pub token: Option<String>,
    pub models_dir: PathBuf,
    pub ffmpeg: String,
    /// Языки, между которыми выбирает tinylid.
    pub auto_languages: Vec<String>,
    /// Какой вариант узбекского брать для "uz".
    pub uz_variant: String,
    /// Писать узбекский действующей латиницей (sh ch oʻ gʻ), а не буквами модели (ş ç ö ğ).
    pub uz_official: bool,
    /// Ниже этой вероятности язык помечается как неуверенный.
    pub language_threshold: f32,
    pub beam: usize,
    /// Потоков на одно распознавание.
    pub threads: usize,
    /// Одновременных распознаваний.
    pub workers: usize,
    /// Сколько ещё запросов может ждать.
    pub queue: usize,
    pub max_upload_bytes: usize,
    pub max_duration: Duration,
    pub upload_timeout: Duration,
}

impl Config {
    pub fn from_env() -> Result<Config, String> {
        Config::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let text = |k: &str, d: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| d.into());
        fn num<T: std::str::FromStr + PartialOrd>(k: &str, v: String, min: T, max: T) -> Result<T, String> {
            match v.parse::<T>() {
                Ok(n) if n >= min && n <= max => Ok(n),
                _ => Err(format!("{k}: недопустимое значение {v:?}")),
            }
        }
        let auto_languages: Vec<String> =
            text("ASR_LANGUAGES", "ru,en,uz").split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        if auto_languages.is_empty() {
            return Err("ASR_LANGUAGES: список пуст".into());
        }
        let uz_official = match text("ASR_UZ_SPELLING", "official").as_str() {
            "official" => true,
            "model" => false,
            v => return Err(format!("ASR_UZ_SPELLING: {v:?}, нужно official или model")),
        };
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        Ok(Config {
            host: text("ASR_HOST", "127.0.0.1"),
            port: num("ASR_PORT", text("ASR_PORT", "8000"), 1, u16::MAX)?,
            token: get("ASR_TOKEN").map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
            models_dir: text("ASR_MODELS_DIR", "models").into(),
            ffmpeg: text("ASR_FFMPEG", "ffmpeg"),
            auto_languages,
            uz_variant: text("ASR_UZ_VARIANT", "uz-Latn"),
            uz_official,
            language_threshold: num("ASR_LANGUAGE_THRESHOLD", text("ASR_LANGUAGE_THRESHOLD", "0.7"), 0.0, 1.0)?,
            beam: num("ASR_BEAM", text("ASR_BEAM", "4"), 1, 32)?,
            threads: num("ASR_THREADS", text("ASR_THREADS", &cpus.min(4).to_string()), 1, 256)?,
            workers: num("ASR_WORKERS", text("ASR_WORKERS", "1"), 1, 256)?,
            queue: num("ASR_QUEUE", text("ASR_QUEUE", "16"), 0, 10_000)?,
            max_upload_bytes: num::<usize>("ASR_MAX_UPLOAD_MB", text("ASR_MAX_UPLOAD_MB", "200"), 1, 4096)? * 1024 * 1024,
            max_duration: Duration::from_secs(num("ASR_MAX_DURATION_MIN", text("ASR_MAX_DURATION_MIN", "120"), 1u64, 1440)? * 60),
            upload_timeout: Duration::from_secs(num("ASR_UPLOAD_TIMEOUT_SEC", text("ASR_UPLOAD_TIMEOUT_SEC", "300"), 1u64, 86_400)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = Config::from_lookup(|_| None).unwrap();
        assert_eq!(c.auto_languages, ["ru", "en", "uz"]);
        assert_eq!((c.workers, c.queue, c.beam), (1, 16, 4));
        assert_eq!(c.host, "127.0.0.1");
        assert!(c.token.is_none());
    }

    #[test]
    fn bad_values_are_errors() {
        for (key, value) in [("ASR_WORKERS", "0"), ("ASR_LANGUAGE_THRESHOLD", "NaN"), ("ASR_PORT", "x"), ("ASR_LANGUAGES", " , ")] {
            let r = Config::from_lookup(|k| (k == key).then(|| value.to_string()));
            assert!(r.is_err(), "{key}={value}");
        }
    }
}
