"""Secrets come from a file (a Docker secret) or, failing that, an environment variable."""

import os
from pathlib import Path


def read_secret(path_env: str, value_env: str, required: bool = True) -> str:
    path = os.environ.get(path_env)
    if path and Path(path).is_file():
        return Path(path).read_text().strip()
    value = os.environ.get(value_env, "")
    if required and not value:
        raise SystemExit(f"set {path_env} (a file) or {value_env}; `just secrets` makes them")
    return value
