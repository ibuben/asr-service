//! Ответы: text, json, verbose_json, srt, vtt.

use serde_json::{Value, json};

use crate::engine::{Transcript, Word};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Json,
    Text,
    Srt,
    Vtt,
    VerboseJson,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        Some(match s.trim() {
            "" | "json" => Format::Json,
            "text" => Format::Text,
            "srt" => Format::Srt,
            "vtt" => Format::Vtt,
            "verbose_json" => Format::VerboseJson,
            _ => return None,
        })
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Format::Json | Format::VerboseJson => "application/json",
            Format::Text => "text/plain; charset=utf-8",
            Format::Srt => "application/x-subrip; charset=utf-8",
            Format::Vtt => "text/vtt; charset=utf-8",
        }
    }
}

/// Новый сегмент после такой паузы, с.
const GAP: f32 = 1.0;
/// Длина, после которой сегмент режется, даже если предложение не кончилось, с.
const MAX_SEGMENT: f32 = 12.0;

/// Слова по предложениям, паузам и предельной длине.
pub fn segments(words: &[Word]) -> Vec<&[Word]> {
    let mut out = Vec::new();
    let mut from = 0;
    for i in 1..=words.len() {
        let cut = i == words.len()
            || words[i - 1].word.trim_end_matches(['"', '»', '”', ')']).ends_with(['.', '!', '?', '…'])
            || words[i].start - words[i - 1].end >= GAP
            || words[i].end - words[from].start > MAX_SEGMENT;
        if cut {
            out.push(&words[from..i]);
            from = i;
        }
    }
    out
}

fn join(words: &[Word]) -> String {
    words.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ")
}

fn time(t: f32, sep: char) -> String {
    let ms = (t.max(0.0) as f64 * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn render(t: &Transcript, format: Format) -> String {
    match format {
        Format::Text => join(&t.words) + "\n",
        Format::Json => {
            let mut v = json!({ "text": join(&t.words) });
            language(&mut v, t);
            v.to_string()
        }
        Format::VerboseJson => {
            let segs: Vec<Value> = segments(&t.words)
                .iter()
                .enumerate()
                .map(|(id, s)| json!({ "id": id, "start": s[0].start, "end": s[s.len() - 1].end, "text": join(s) }))
                .collect();
            let mut v = json!({
                "task": "transcribe",
                "duration": t.duration,
                "text": join(&t.words),
                "segments": segs,
                "words": t.words,
                "processing_seconds": t.processing_seconds,
            });
            language(&mut v, t);
            v.to_string()
        }
        Format::Srt => segments(&t.words)
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}\n{} --> {}\n{}\n\n", i + 1, time(s[0].start, ','), time(s[s.len() - 1].end, ','), join(s)))
            .collect(),
        Format::Vtt => {
            let cues: String = segments(&t.words)
                .iter()
                .map(|s| format!("{} --> {}\n{}\n\n", time(s[0].start, '.'), time(s[s.len() - 1].end, '.'), join(s)))
                .collect();
            format!("WEBVTT\n\n{cues}")
        }
    }
}

fn language(v: &mut Value, t: &Transcript) {
    v["language"] = json!(t.language);
    v["language_probability"] = json!(t.language_probability);
    v["language_uncertain"] = json!(t.language_uncertain);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(word: &str, start: f32, end: f32) -> Word {
        Word { word: word.into(), start, end }
    }

    fn sample() -> Transcript {
        Transcript {
            language: Some("ru".into()),
            language_probability: Some(0.5),
            language_uncertain: true,
            duration: 70.0,
            words: vec![w("Да.", 0.5, 0.9), w("Это", 1.0, 1.2), w("всё", 1.3, 1.5), w("потом", 61.25, 61.5)],
            processing_seconds: 0.1,
        }
    }

    #[test]
    fn segments_cut_at_sentences_and_pauses() {
        let t = sample();
        assert_eq!(segments(&t.words).iter().map(|s| join(s)).collect::<Vec<_>>(), ["Да.", "Это всё", "потом"]);
        assert!(segments(&[]).is_empty());
    }

    #[test]
    fn long_sentence_is_cut() {
        let words: Vec<Word> = (0..60).map(|i| w("а", i as f32 * 0.5, i as f32 * 0.5 + 0.4)).collect();
        let s = segments(&words);
        assert!(s.len() > 1 && s.iter().all(|s| s[s.len() - 1].end - s[0].start <= MAX_SEGMENT));
        assert_eq!(s.iter().map(|s| s.len()).sum::<usize>(), 60);
    }

    #[test]
    fn subtitles() {
        let t = sample();
        assert!(render(&t, Format::Srt).ends_with("3\n00:01:01,250 --> 00:01:01,500\nпотом\n\n"));
        assert!(render(&t, Format::Vtt).starts_with("WEBVTT\n\n00:00:00.500 --> 00:00:00.900\nДа.\n"));
        assert_eq!(time(3661.0, ','), "01:01:01,000");
    }

    #[test]
    fn verbose_json_has_segments_and_language() {
        let v: Value = serde_json::from_str(&render(&sample(), Format::VerboseJson)).unwrap();
        assert_eq!(v["segments"][1]["text"], "Это всё");
        assert_eq!(v["words"][0]["word"], "Да.");
        assert_eq!(v["language_uncertain"], true);
    }

    #[test]
    fn no_speech() {
        let v: Value = serde_json::from_str(&render(&Transcript::default(), Format::VerboseJson)).unwrap();
        assert_eq!(v["text"], "");
        assert!(v["language"].is_null() && v["segments"].as_array().unwrap().is_empty());
    }
}
