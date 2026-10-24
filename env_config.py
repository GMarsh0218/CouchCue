"""Load local .env settings without additional Python dependencies."""
import os
from pathlib import Path
import re


def load_env(path=None):
    """Load literal values; existing process variables take precedence.

    Supports KEY=value, optional export, single/double quotes, and comments.
    Values are never expanded, so passwords can contain dollar signs and slashes.
    """
    path = Path(path) if path is not None else Path(__file__).resolve().parent / '.env'
    if not path.is_file():
        return
    values = {}
    for number, line in enumerate(path.read_text(encoding='utf-8-sig').splitlines(), 1):
        line = line.strip()
        if not line or line.startswith('#'):
            continue
        match = re.fullmatch(r'(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)', line)
        if not match:
            raise ValueError(f'{path.name} line {number}: expected KEY=value.')
        key, value = match.groups()
        if value.startswith(('"', "'")):
            end = value.find(value[0], 1)
            if end < 0 or (value[end + 1:].strip() and not value[end + 1:].lstrip().startswith('#')):
                raise ValueError(f'{path.name} line {number}: invalid quoted value.')
            value = value[1:end]
        else:
            value = re.split(r'\s+#', value, maxsplit=1)[0].rstrip()
        values[key] = value
    for key, value in values.items():
        os.environ.setdefault(key, value)
