<?php

const TINYASR_URL = "http://АДРЕС_СЕРВЕРА:8001/v1/audio/transcriptions";
const TINYASR_TOKEN = "ВСТАВЬТЕ_ТОКЕН_ИЗ_ENV";
const WHISPER_URL = "http://АДРЕС_СЕРВЕРА:9900/asr";

/** Сначала tinyasr; если он недоступен или вернул ошибку - старый Whisper. */
function asr(string $file): string {
    $text = asr_request(TINYASR_URL, $file, 60, ["Authorization: Bearer " . TINYASR_TOKEN]);
    if ($text === null) {
        $text = asr_request(WHISPER_URL, $file, 120);
    }
    return $text ?? "";
}

/** Текст (пустой, если речи нет) или null при ошибке. */
function asr_request(string $url, string $file, int $timeout, array $headers = []): ?string {
    $ch = curl_init($url);
    curl_setopt_array($ch, [
        CURLOPT_POST => true,
        CURLOPT_RETURNTRANSFER => true,
        CURLOPT_CONNECTTIMEOUT => 3,
        CURLOPT_TIMEOUT => $timeout,
        CURLOPT_HTTPHEADER => $headers,
        CURLOPT_POSTFIELDS => [
            "file" => new CURLFile($file, "audio/ogg")
        ]
    ]);
    $res = curl_exec($ch);
    $code = curl_getinfo($ch, CURLINFO_HTTP_CODE);
    $error = curl_error($ch);

    $json = is_string($res) ? json_decode($res, true) : null;
    if ($code !== 200 || !is_string($json['text'] ?? null)) {
        error_log("ASR $url: HTTP $code $error " . ($json['error']['message'] ?? ""));
        return null;
    }
    if (isset($json['language_probability'])) {
        error_log(sprintf("ASR tinyasr: язык %s, p=%.2f", $json['language'], $json['language_probability']));
    }
    return trim($json['text']);
}
