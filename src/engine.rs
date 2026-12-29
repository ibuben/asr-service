//! Ядро: файл -> язык -> слова.

use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::Serialize;
use tinyasr::{Models, SAMPLE_RATE, Transcription, lid};

use crate::audio;
use crate::config::Config;
use crate::uzbek;

const PACKS: [&str; 2] = ["en-ru-uk.tzf", "uz.tzf"];
/// tinylid слышит первые 30 с речи; ищем их окнами по минуте, если запись начинается с тишины или музыки.
const LID_WINDOW: usize = 60 * SAMPLE_RATE as usize;

#[derive(Debug, PartialEq)]
pub enum Error {
    BadRequest(String),
    Cancelled,
    Internal(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::BadRequest(s) | Error::Internal(s) => f.write_str(s),
            Error::Cancelled => f.write_str("запрос отменён"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    /// None: определить автоматически.
    pub language: Option<String>,
    /// Подсказки: термины и имена через запятую или с новой строки.
    pub prompt: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Word {
    pub word: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Transcript {
    /// Код модели ("ru", "uz-Latn"); None: речи нет.
    pub language: Option<String>,
    /// None: язык задан в запросе или речи нет.
    pub language_probability: Option<f32>,
    pub language_uncertain: bool,
    pub duration: f32,
    pub words: Vec<Word>,
    pub processing_seconds: f32,
}

/// Распознаватель, как его видит HTTP-сервер (в тестах подменяется).
pub trait Recognizer: Send + Sync + 'static {
    fn transcribe(&self, path: &Path, req: &Request, cancel: &AtomicBool) -> Result<Transcript, Error>;
    /// Код языка модели для кода из запроса.
    fn resolve(&self, language: &str) -> Result<String, Error>;
    fn languages(&self) -> Vec<String>;
}

pub struct Engine {
    packs: Vec<Models>,
    lid: lid::Model,
    cfg: Config,
}

impl Engine {
    pub fn load(cfg: &Config) -> Result<Engine, String> {
        let file = |name: &str| cfg.models_dir.join(name);
        let vad_path = file("silero_vad.onnx");
        let vad = std::fs::read(&vad_path).map_err(|e| format!("{}: {e}", vad_path.display()))?;
        let mut packs = Vec::new();
        for name in PACKS {
            let p = file(name);
            let mut m = Models::load_file(&p, &vad_path).map_err(|e| format!("{}: {e}", p.display()))?;
            m.set_threads(cfg.threads);
            packs.push(m);
        }
        let p = file("tinylid.bin");
        let mut lid = lid::Model::from_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        lid.set_vad(&vad).map_err(|e| format!("VAD для tinylid: {e}"))?;
        lid.set_threads(cfg.threads);
        let engine = Engine { packs, lid, cfg: cfg.clone() };
        // ошибка в настройках языков должна быть видна при запуске, а не в запросе
        for l in &cfg.auto_languages {
            engine.resolve(l).map_err(|e| format!("ASR_LANGUAGES: {e}"))?;
        }
        if !cfg.uz_variant.to_lowercase().starts_with("uz-") {
            return Err(format!("ASR_UZ_VARIANT: {:?} не вариант узбекского", cfg.uz_variant));
        }
        engine.resolve(&cfg.uz_variant).map_err(|e| format!("ASR_UZ_VARIANT: {e}"))?;
        Ok(engine)
    }

    fn pack_of(&self, code: &str) -> Option<(&Models, String)> {
        self.packs.iter().find_map(|m| m.langs().iter().find(|l| l.eq_ignore_ascii_case(code)).map(|l| (m, l.to_string())))
    }

    fn detect(&self, pcm: &[f32]) -> Option<(String, f32)> {
        let candidates: Vec<&str> = self.cfg.auto_languages.iter().map(String::as_str).collect();
        pcm.chunks(LID_WINDOW).find_map(|w| self.lid.detect(w, &candidates))
    }
}

impl Recognizer for Engine {
    fn languages(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for l in self.packs.iter().flat_map(|m| m.langs()) {
            // английский есть в обоих пакетах; работает первый
            if !out.iter().any(|o| o == l) {
                out.push(l.to_string());
            }
        }
        out
    }

    fn resolve(&self, language: &str) -> Result<String, Error> {
        let l = language.trim().replace('_', "-");
        let code = if l.eq_ignore_ascii_case("uz") { self.cfg.uz_variant.clone() } else { l.clone() };
        self.pack_of(&code)
            // "ru-RU", "en-US": регион не важен, но "uz-XX" мог бы значить другое письмо
            .or_else(|| code.split_once('-').filter(|(b, _)| !b.eq_ignore_ascii_case("uz")).and_then(|(b, _)| self.pack_of(b)))
            .map(|(_, c)| c)
            .ok_or_else(|| Error::BadRequest(format!("язык {language:?} не поддерживается; доступны: auto, uz, {}", self.languages().join(", "))))
    }

    fn transcribe(&self, path: &Path, req: &Request, cancel: &AtomicBool) -> Result<Transcript, Error> {
        let t0 = Instant::now();
        let fixed = req.language.as_deref().map(|l| self.resolve(l)).transpose()?;
        let pcm = audio::decode(&self.cfg.ffmpeg, path, self.cfg.max_duration, cancel)?;
        let mut out = Transcript { duration: pcm.len() as f32 / SAMPLE_RATE as f32, ..Default::default() };

        let code = match fixed {
            Some(c) => c,
            None => {
                let Some((lang, p)) = self.detect(&pcm) else {
                    out.processing_seconds = t0.elapsed().as_secs_f32();
                    return Ok(out); // речи нет
                };
                out.language_probability = Some(p);
                out.language_uncertain = p < self.cfg.language_threshold;
                self.resolve(&lang)?
            }
        };
        let (models, code) = self.pack_of(&code).ok_or_else(|| Error::Internal(format!("нет пакета для {code}")))?;
        out.language = Some(code.clone());

        let mut t = Transcription::new(models, &code, self.cfg.beam).map_err(Error::Internal)?;
        let uz_latin = uzbek::is_latin(&code);
        let hints: Vec<String> = phrases(&req.prompt).into_iter().map(|p| if uz_latin { uzbek::to_model(p) } else { p.into() }).collect();
        t.set_context_phrases(&hints.iter().map(String::as_str).collect::<Vec<_>>(), 0.0);
        let spell = |w: &str| if uz_latin && self.cfg.uz_official { uzbek::to_official(w) } else { w.to_string() };
        // Вся запись сразу, слова - после finish(): при чтении между порциями tinyasr может потерять первое слово
        // (https://github.com/dkaraush/tinyasr/pull/84).
        t.push(&pcm);
        drop(pcm);
        t.finish();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let Some(piece) = t.next() else { break };
            out.words.extend(piece.into_iter().map(|w| Word { word: spell(w.text.trim()), start: w.start, end: w.end }).filter(|w| !w.word.is_empty()));
        }
        out.processing_seconds = t0.elapsed().as_secs_f32();
        Ok(out)
    }
}

/// Подсказки из поля prompt. Длинные куски - это обычный текст (так prompt используют с Whisper), их пропускаем.
pub fn phrases(prompt: &str) -> Vec<&str> {
    prompt
        .split([',', ';', '\n'])
        .map(|s| s.trim().trim_end_matches('.'))
        .filter(|s| !s.is_empty() && s.chars().count() <= 60 && s.split_whitespace().count() <= 4)
        .take(100)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn prompt_to_phrases() {
        assert_eq!(super::phrases("Sentry, CORS\nПётр Иванов."), ["Sentry", "CORS", "Пётр Иванов"]);
        assert!(super::phrases("Это обычное предложение про вчерашний разговор с клиентом.").is_empty());
        assert!(super::phrases(" ,\n").is_empty());
    }
}
