#!/bin/sh
# Скачивает модели закреплённой версии tinyasr, сверяет SHA-256 и распаковывает.
# Использование: scripts/fetch-models.sh [каталог]
set -eu
COMMIT=c2e03f26442ab2e4b9e14c3919a85eede2f86d84
DIR=${1:-models}
mkdir -p "$DIR"
cd "$DIR"
while read -r sum name; do
    [ -f "$name.gz" ] && echo "$sum  $name.gz" | sha256sum -c - >/dev/null 2>&1 ||
        curl -fsSL --retry 3 -o "$name.gz" "https://raw.githubusercontent.com/dkaraush/tinyasr/$COMMIT/models/$name.gz"
    echo "$sum  $name.gz" | sha256sum -c -
    gunzip -c "$name.gz" > "$name.tmp"
    mv "$name.tmp" "$name"
    rm "$name.gz"
done <<'EOF'
5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53 en-ru-uk.tzf
525696fb30a35ca5adb5615faec55553f451b9c2aa5401b33fa15bec2ae833b6 uz.tzf
3c5a84e8ef21c8245f07a9fe1f3ea2c0bf1366b2a2db7ecc26668d491ecf8e79 tinylid.bin
4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13 silero_vad.onnx
EOF
