# asr-service

Распознавание речи на [tinyasr](https://github.com/dkaraush/tinyasr) с API в формате OpenAI. Язык записи (русский, английский, узбекский) определяется автоматически, один на запись. GPU не нужен.

## Запуск на сервере

Нужны Docker с Compose и около 3 ГБ на диске на время сборки. В папке репозитория:

```bash
[ -f .env ] || echo "ASR_TOKEN=$(openssl rand -hex 32)" > .env
chmod 600 .env
docker compose up -d --build
docker compose ps
```

Дождитесь статуса `healthy`. Токен для клиентов лежит в `.env`.

Модели скачиваются при сборке образа и сверяются по SHA-256. По умолчанию сервис доступен только на `127.0.0.1:8001`. Чтобы открыть его во внутренней сети, задайте в `.env` адрес сервера: `ASR_PUBLISH_HOST=10.0.0.5`. Порт меняется через `ASR_PUBLISH_PORT`. Не публикуйте сервис в интернет: трафик не шифруется.

Пример для PHP-бота с запасным Whisper: [examples/asr.php](examples/asr.php).

```bash
. ./.env
curl http://127.0.0.1:8001/v1/audio/transcriptions \
  -H "Authorization: Bearer $ASR_TOKEN" \
  -F file=@запись.ogg -F response_format=verbose_json
```

## API

`POST /v1/audio/transcriptions`, поля `multipart/form-data`:

| Поле | Значение |
|---|---|
| `file` | аудио или видео в обычном формате |
| `language` | пусто или `auto`: определить; иначе `ru`, `en`, `uk`, `uz`, `uz-Latn`, `uz-Latin-Russian`, `uz-Cyrl` |
| `response_format` | `json`, `text`, `srt`, `vtt`, `verbose_json` |
| `prompt` | термины и имена через запятую, до 4 слов каждый; обычный текст пропускается |

`model`, `temperature` и `timestamp_granularities[]` принимаются, но ни на что не влияют. `stream=true` не поддерживается.

В `json` и `verbose_json` есть `language`, `language_probability` и `language_uncertain`. Если речи нет, `text` пустой, а `language` равен `null`.

Ошибки: `400` неверный запрос или файл, `401` токен, `408` долгая передача, `413` большой файл, `503` очередь заполнена (есть `Retry-After`).

`GET /health` (без токена) показывает число выполняемых и ждущих запросов, `GET /v1/models` нужен клиентам OpenAI.

## Настройки

| Переменная | По умолчанию | |
|---|---|---|
| `ASR_TOKEN` | | Bearer-токен; Compose без него не запустится |
| `ASR_LANGUAGES` | `ru,en,uz` | из чего выбирать язык |
| `ASR_UZ_VARIANT` | `uz-Latn` | или `uz-Latin-Russian`, `uz-Cyrl` |
| `ASR_UZ_SPELLING` | `official` | `official`: sh ch oʻ gʻ; `model`: ş ç ö ğ |
| `ASR_LANGUAGE_THRESHOLD` | `0.7` | ниже этого язык помечается неуверенным |
| `ASR_WORKERS` | `1` | одновременных распознаваний |
| `ASR_THREADS` | до 4 | потоков на распознавание |
| `ASR_QUEUE` | `16` | сколько запросов может ждать |
| `ASR_BEAM` | `4` | меньше: быстрее, но хуже |
| `ASR_MAX_UPLOAD_MB` | `200` | |
| `ASR_MAX_DURATION_MIN` | `120` | |
| `ASR_UPLOAD_TIMEOUT_SEC` | `300` | |

`ASR_WORKERS` × `ASR_THREADS` не стоит делать больше числа ядер. Память: около 130 МБ на модели плюс примерно 450 МБ на каждый час записи, пока она распознаётся.

Переменные, которых нет в `docker-compose.yml`, добавьте в его раздел `environment`.

## Сравнение с Whisper

Разложите записи по папкам с кодом языка. Рядом положите точный текст с тем же именем, хотя бы для 15-20 записей на язык:

```
recordings/ru/звонок1.ogg
recordings/ru/звонок1.txt
recordings/uz/звонок2.ogg
```

Нужен только Python 3.8+:

```bash
export ASR_TOKEN=$(sed -n 's/^ASR_TOKEN=//p' .env)
python3 scripts/compare.py recordings --whisper http://127.0.0.1:9000
```

- `WHISPER_TOKEN` (переменная): токен Whisper, если он нужен.
- `--whisper-model`: поле `model`, если Whisper не принимает `whisper-1`.
- `--whisper-container` и `--tinyasr-container`: имена контейнеров, чтобы сравнить процессорное время и память.
- `--set-language`: передать обоим язык из имени папки, чтобы сравнить только распознавание.

Итог в `compare-out/report.md` и `compare-out/results.csv`; там есть тексты записей. Регистр, пунктуация и узбекский алфавит на WER не влияют, а числа цифрами и словами считаются разными: пишите их в точном тексте так, как хотите видеть.

## Без Docker

Нужны Rust 1.88+ и ffmpeg.

```bash
sh scripts/fetch-models.sh models
cargo test
python3 tests/test_compare.py
cargo run --release -- transcribe запись.ogg
cargo run --release -- serve
```

## Обновление tinyasr

Исходники лежат в `vendor/tinyasr`, коммит записан в `vendor/tinyasr/COMMIT`. При обновлении замените их, а также `COMMIT` и суммы в `scripts/fetch-models.sh`, и заново проверьте точность на своих записях.

## Лицензии

tinyasr и его модели: Apache 2.0 (`vendor/tinyasr/LICENSE`). Silero VAD: MIT. В образ входит ffmpeg из Debian (GPL).
