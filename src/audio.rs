//! Любой аудиофайл -> 16 кГц моно через ffmpeg.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::engine::Error;

const RATE: u64 = tinyasr::SAMPLE_RATE as u64;

/// Только обычные контейнеры: плейлисты (HLS, concat) могут ссылаться на чужие файлы и адреса.
const FORMATS: &str = "wav,w64,mp3,ogg,flac,aac,amr,aiff,caf,asf,avi,matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,au";

struct Killed(Child);
impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn decode(ffmpeg: &str, path: &Path, max: Duration, cancel: &AtomicBool) -> Result<Vec<f32>, Error> {
    let child = Command::new(ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file,pipe", "-format_whitelist", FORMATS, "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-vn", "-t"])
        .arg((max.as_secs() + 1).to_string())
        .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Internal(format!("не удалось запустить ffmpeg ({ffmpeg}): {e}")))?;
    let mut child = Killed(child);
    let mut stdout = child.0.stdout.take().expect("stdout is piped");
    let mut stderr = child.0.stderr.take().expect("stderr is piped");
    // stderr читается отдельно, иначе его переполненный буфер остановит ffmpeg
    let errors = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = stderr.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });

    let mut pcm: Vec<f32> = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    let mut have = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let n = stdout.read(&mut buf[have..]).map_err(|e| Error::Internal(format!("чтение ffmpeg: {e}")))?;
        if n == 0 {
            break;
        }
        have += n;
        let whole = have & !1;
        pcm.extend(buf[..whole].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0));
        buf.copy_within(whole..have, 0);
        have -= whole;
    }
    let status = child.0.wait().map_err(|e| Error::Internal(format!("ffmpeg: {e}")))?;
    let message = errors.join().unwrap_or_default();
    if !status.success() {
        // подробности только в журнал: в них пути сервера
        eprintln!("ffmpeg: {}", message.trim());
        return Err(Error::BadRequest("не удалось прочитать аудио: файл повреждён или формат не поддерживается".into()));
    }
    if pcm.len() as u64 > max.as_secs() * RATE {
        return Err(Error::BadRequest(format!("запись длиннее {} мин", max.as_secs() / 60)));
    }
    Ok(pcm)
}
