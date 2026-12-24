#!/bin/sh
set -eu
cd "$(dirname "$0")"
umask 077
PYTHON="${PYTHON:-python3}"
"$PYTHON" -c 'import sys; sys.version_info >= (3,11) or sys.exit("Требуется Python 3.11 или новее")'
if [ ! -x .venv/bin/python ]; then
  "$PYTHON" -m venv .venv
fi
if ! .venv/bin/python -c 'import fastapi, openpyxl, uvicorn, pydantic' 2>/dev/null || ! cmp -s requirements.txt .venv/fabric.requirements; then
  .venv/bin/python -m pip install -r requirements.txt
  cp requirements.txt .venv/fabric.requirements
fi
printf '\nОткройте http://127.0.0.1:8765/ после запуска сервера. Для остановки нажмите Ctrl+C.\n\n'
exec .venv/bin/python fabric.py serve --demo
