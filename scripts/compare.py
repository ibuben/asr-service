#!/usr/bin/env python3
"""Сравнение Whisper и tinyasr через /v1/audio/transcriptions. Нужен только Python 3.8+.

Папка с записями:
    recordings/ru/звонок1.ogg      язык записи - имя подпапки (ru, en, uz)
    recordings/ru/звонок1.txt      точный текст, если есть: без него WER не считается

Запуск:
    export ASR_TOKEN=...           токен tinyasr
    export WHISPER_TOKEN=...       если нужен Whisper
    python3 scripts/compare.py recordings --whisper http://127.0.0.1:9000

Итог: compare-out/report.md и compare-out/results.csv. В них есть тексты записей.
"""

import argparse
import csv
import json
import os
import random
import re
import subprocess
import sys
import time
import unicodedata
import urllib.error
import urllib.request
import uuid
from pathlib import Path

AUDIO = {".wav", ".mp3", ".ogg", ".oga", ".opus", ".m4a", ".mp4", ".flac", ".webm", ".aac", ".amr", ".mkv", ".mov", ".3gp"}
SYSTEMS = ("whisper", "tinyasr")
LANGUAGES = {"russian": "ru", "english": "en", "uzbek": "uz", "ukrainian": "uk", "kazakh": "kk", "tajik": "tg", "turkish": "tr",
             "azerbaijani": "az", "tatar": "tt", "persian": "fa", "arabic": "ar"}
# Адреса локальные: системный прокси не нужен
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))

# ------------------------------------------------------------------ метрики

UZ_CYRILLIC = dict(zip("абвгдёжзийклмнопрстуфхцчшъэюяўқғҳы",
                       ["a", "b", "v", "g", "d", "yo", "j", "z", "i", "y", "k", "l", "m", "n", "o", "p", "r", "s", "t", "u", "f", "x", "s",
                        "ch", "sh", "", "e", "yu", "ya", "o", "q", "g", "h", "i"]))
UZ_LATIN = {"ş": "sh", "ç": "ch", "ö": "o", "ğ": "g"}
APOSTROPHES = re.compile("[ʻʼ’‘`´'ʹ]")


def uzbek(text):
    """Кириллица и все виды латиницы -> одно письмо, чтобы WER не штрафовал за алфавит."""
    text = re.sub(r"(^|[\saeiouаеёиоуэюяўъь])е", r"\1ye", text)
    return "".join(UZ_CYRILLIC.get(c, UZ_LATIN.get(c, "e" if c == "е" else "" if c == "ь" else c)) for c in text)


def words(text, lang):
    text = APOSTROPHES.sub("", unicodedata.normalize("NFC", text).lower())
    text = uzbek(text) if lang == "uz" else text.replace("ё", "е")
    return re.sub(r"[^\w\s]|_", " ", text).split()


def distance(ref, hyp):
    row = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        new = [i]
        for j, h in enumerate(hyp, 1):
            new.append(min(new[-1] + 1, row[j] + 1, row[j - 1] + (r != h)))
        row = new
    return row[-1]


def lost_start(ref, hyp):
    """Потеряны 1-3 первых слова: текст начинается сразу со следующих."""
    return any(len(ref) >= k + 2 and hyp[:2] == ref[k:k + 2] for k in (1, 2, 3)) and hyp[:1] != ref[:1]


def wer(pairs):
    n = sum(p[1] for p in pairs)
    return 100 * sum(p[0] for p in pairs) / n if n else None


def bootstrap(a, b, rounds=2000):
    """95% интервал разницы WER (tinyasr - whisper) по записям."""
    rng = random.Random(1)
    n = len(a)
    diffs = []
    for _ in range(rounds):
        idx = [rng.randrange(n) for _ in range(n)]
        diffs.append(wer([b[i] for i in idx]) - wer([a[i] for i in idx]))
    diffs.sort()
    return diffs[int(rounds * 0.025)], diffs[int(rounds * 0.975) - 1]


# ------------------------------------------------------------------ запросы

def transcribe(url, token, model, path, language, timeout):
    boundary = uuid.uuid4().hex
    fields = {"model": model, "response_format": "verbose_json"}
    if language:
        fields["language"] = language
    body = b"".join(f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in fields.items())
    # имя файла не передаётся, только расширение
    body += (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="audio{path.suffix.lower()}"\r\n'
             "Content-Type: application/octet-stream\r\n\r\n").encode() + path.read_bytes() + f"\r\n--{boundary}--\r\n".encode()
    headers = {"Content-Type": f"multipart/form-data; boundary={boundary}"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    for attempt in range(5):
        t0 = time.perf_counter()
        try:
            with HTTP.open(urllib.request.Request(url, body, headers), timeout=timeout) as r:
                v = json.loads(r.read())
            lang = str(v.get("language") or "").lower()
            return {"text": (v.get("text") or "").strip(), "language": LANGUAGES.get(lang, lang.split("-")[0]),
                    "probability": v.get("language_probability"), "duration": v.get("duration"),
                    "seconds": time.perf_counter() - t0, "error": ""}
        except urllib.error.HTTPError as e:
            error = f"HTTP {e.code}: {e.read(300).decode(errors='replace')}"
            if e.code not in (429, 503):
                break
            time.sleep(5)
        except (OSError, ValueError) as e:
            error = f"{type(e).__name__}: {e}"
            break
    return {"text": "", "language": "", "probability": None, "duration": None, "seconds": None, "error": error}


def endpoint(url):
    url = url.rstrip("/")
    if url.endswith("/audio/transcriptions"):
        return url
    return url + ("" if url.endswith("/v1") else "/v1") + "/audio/transcriptions"


def cpu_seconds(container):
    """Процессорное время контейнера (cgroup v2) или None."""
    try:
        out = subprocess.run(["docker", "exec", container, "cat", "/sys/fs/cgroup/cpu.stat"], capture_output=True, text=True, timeout=15)
        return int(re.search(r"usage_usec (\d+)", out.stdout).group(1)) / 1e6
    except (OSError, AttributeError, subprocess.SubprocessError):
        return None


def memory(container):
    try:
        out = subprocess.run(["docker", "stats", "--no-stream", "--format", "{{.MemUsage}}", container], capture_output=True, text=True, timeout=15)
        return out.stdout.split("/")[0].strip() or None
    except (OSError, subprocess.SubprocessError):
        return None


# ------------------------------------------------------------------ отчёт

def fmt(v, suffix="", digits=1):
    return "-" if v is None else f"{v:.{digits}f}{suffix}".replace(".", ",")


def median(xs):
    xs = sorted(xs)
    return None if not xs else (xs[len(xs) // 2] + xs[(len(xs) - 1) // 2]) / 2


def report(rows, resources, min_lang, forced):
    out = ["# Whisper и tinyasr", "", "| Язык | Записей | С текстом | WER Whisper | WER tinyasr | Разница (95%) | Язык верно: Whisper | tinyasr |",
           "|---|---|---|---|---|---|---|---|"]
    verdict = []
    for lang in sorted({r["lang"] for r in rows}):
        rs = [r for r in rows if r["lang"] == lang]
        ref = [r for r in rs if r["ref_words"]]
        pairs = {s: [(r[s]["errors"], r["ref_words"]) for r in ref] for s in SYSTEMS}
        w = {s: wer(pairs[s]) for s in SYSTEMS}
        lo, hi = bootstrap(pairs["whisper"], pairs["tinyasr"]) if len(ref) > 1 else (None, None)
        good = {s: 100 * sum(r[s]["language"] == lang for r in rs) / len(rs) for s in SYSTEMS}
        diff = "-" if lo is None else f"{fmt(w['tinyasr'] - w['whisper'])} ({fmt(lo)}…{fmt(hi)})"
        cells = ["задан", "задан"] if forced else [fmt(good[s], "%", 0) for s in SYSTEMS]
        out.append(f"| {lang} | {len(rs)} | {len(ref)} | {fmt(w['whisper'], '%')} | {fmt(w['tinyasr'], '%')} | {diff} | {cells[0]} | {cells[1]} |")
        if lo is None:
            verdict.append(f"- **{lang}: нет вывода**, нужно хотя бы 2 записи с текстом (лучше 15-20).")
        elif hi < 0:
            verdict.append(f"- **{lang}: tinyasr точнее**, разница больше случайного разброса.")
        elif lo > 0:
            verdict.append(f"- **{lang}: Whisper точнее**, разница больше случайного разброса.")
        else:
            verdict.append(f"- **{lang}: разница в пределах случайного разброса**, нужно больше записей.")
        if not forced and good["tinyasr"] < min_lang:
            verdict.append(f"- **{lang}: tinyasr верно определил язык только в {fmt(good['tinyasr'], '%', 0)} записей**, цель {min_lang}%.")
    out += ["", "## Вывод", ""] + verdict

    out += ["", "## Надёжность и скорость", "", "| | Whisper | tinyasr |", "|---|---|---|"]

    def line(name, f):
        out.append(f"| {name} | {f('whisper')} | {f('tinyasr')} |")

    line("Ошибок запроса", lambda s: str(sum(bool(r[s]["error"]) for r in rows)))
    line("Пустой ответ при непустом тексте", lambda s: str(sum(bool(r["ref_words"]) and not r[s]["error"] and not r[s]["text"] for r in rows)))
    line("Потеряны первые слова", lambda s: f"{sum(r[s]['lost_start'] for r in rows)} из {sum(bool(r['ref_words']) for r in rows)}")
    line("Время ответа, медиана", lambda s: fmt(median([r[s]["seconds"] for r in rows if r[s]["seconds"] is not None]), " с", 2))
    line("Время ответа, худшее", lambda s: fmt(max([r[s]["seconds"] for r in rows if r[s]["seconds"] is not None], default=None), " с", 2))

    def speed(s):
        ok = [(r["duration"], r[s]["seconds"]) for r in rows if r["duration"] and r[s]["seconds"]]
        return fmt(sum(d for d, _ in ok) / sum(t for _, t in ok), "×", 0) if ok else "-"

    line("Быстрее реального времени", speed)
    line("Процессорное время", lambda s: fmt(resources[s].get("cpu"), " с"))
    line("Память после прогона", lambda s: resources[s].get("memory") or "-")

    out += ["", "## Что послушать самому", "", "Записи, где тексты расходятся сильнее всего:", ""]
    for r in sorted(rows, key=lambda r: -r["disagreement"])[:10]:
        out += [f"### {r['file']} ({fmt(100 * r['disagreement'], '%', 0)} расхождения)", ""]
        if r["reference"]:
            out += [f"- Точный текст: {r['reference']}"]
        for s in SYSTEMS:
            out += [f"- {s} [{r[s]['language'] or '?'}]: {r[s]['error'] or r[s]['text'] or '(пусто)'}"]
        out += [""]
    return "\n".join(out) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("folder", type=Path)
    ap.add_argument("--whisper", required=True, help="адрес Whisper, например http://127.0.0.1:9000")
    ap.add_argument("--tinyasr", default="http://127.0.0.1:8001")
    ap.add_argument("--whisper-model", default="whisper-1", help="поле model для Whisper")
    ap.add_argument("--whisper-container", help="имя контейнера: измерить CPU и память")
    ap.add_argument("--tinyasr-container", help="имя контейнера: измерить CPU и память")
    ap.add_argument("--set-language", action="store_true", help="передавать обоим язык из имени подпапки, а не определять")
    ap.add_argument("--min-language", type=float, default=95, help="цель по определению языка, %%")
    ap.add_argument("--timeout", type=float, default=1800)
    ap.add_argument("--out", type=Path, default=Path("compare-out"))
    a = ap.parse_args()

    files = sorted(p for p in a.folder.glob("*/*") if p.suffix.lower() in AUDIO)
    if not files:
        sys.exit(f"В {a.folder} нет записей вида ru/запись.ogg")
    target = {"whisper": (endpoint(a.whisper), os.environ.get("WHISPER_TOKEN"), a.whisper_model),
              "tinyasr": (endpoint(a.tinyasr), os.environ.get("ASR_TOKEN"), "tinyasr")}
    containers = {"whisper": a.whisper_container, "tinyasr": a.tinyasr_container}

    # прогрев: загрузка модели не должна попасть в замеры, а неверный адрес или токен виден сразу
    for s in SYSTEMS:
        r = transcribe(*target[s], files[0], None, a.timeout)
        if r["error"]:
            sys.exit(f"{s} ({target[s][0]}): {r['error']}")

    cpu0 = {s: cpu_seconds(c) if c else None for s, c in containers.items()}
    rows = []
    for i, p in enumerate(files):
        lang = p.parent.name.lower()
        txt = p.with_suffix(".txt")
        reference = txt.read_text(encoding="utf-8-sig").strip() if txt.exists() else ""
        ref = words(reference, lang)
        row = {"file": f"{p.parent.name}/{p.name}", "lang": lang, "reference": reference, "ref_words": len(ref)}
        # по очереди, меняя порядок: сервисы не мешают друг другу
        for s in SYSTEMS if i % 2 else SYSTEMS[::-1]:
            r = transcribe(*target[s], p, lang if a.set_language else None, a.timeout)
            hyp = words(r["text"], lang)
            r["hyp"] = hyp
            r["errors"] = distance(ref, hyp) if ref else 0
            r["lost_start"] = bool(ref) and lost_start(ref, hyp)
            row[s] = r
        w, t = row["whisper"].pop("hyp"), row["tinyasr"].pop("hyp")
        row["disagreement"] = distance(w, t) / max(len(w), len(t), 1)
        row["duration"] = row["tinyasr"]["duration"] or row["whisper"]["duration"]
        rows.append(row)
        print(f"[{i + 1}/{len(files)}] {row['file']}", file=sys.stderr)

    resources = {}
    for s, c in containers.items():
        now = cpu_seconds(c) if c else None
        resources[s] = {"cpu": now - cpu0[s] if now is not None and cpu0[s] is not None else None, "memory": memory(c) if c else None}

    a.out.mkdir(parents=True, exist_ok=True)
    text = report(rows, resources, a.min_language, a.set_language)
    (a.out / "report.md").write_text(text, encoding="utf-8")
    with open(a.out / "results.csv", "w", encoding="utf-8-sig", newline="") as f:
        c = csv.writer(f, delimiter=";")
        c.writerow(["file", "lang", "duration", "reference"] + [f"{s}_{k}" for s in SYSTEMS for k in ("wer", "language", "probability", "seconds", "lost_start", "text", "error")])
        for r in rows:
            c.writerow([r["file"], r["lang"], r["duration"], r["reference"]] + [
                v for s in SYSTEMS for v in (round(100 * r[s]["errors"] / r["ref_words"], 1) if r["ref_words"] else "", r[s]["language"],
                                             r[s]["probability"], r[s]["seconds"], int(r[s]["lost_start"]), r[s]["text"], r[s]["error"])])
    sys.stdout.reconfigure(encoding="utf-8")
    print(text.split("## Что послушать")[0])
    print(f"Подробности: {a.out / 'report.md'}, {a.out / 'results.csv'}")


if __name__ == "__main__":
    main()
