"""Export / import every Clickwell setting as one .clickwell.json file."""
import json
import re

from . import backends

FORMAT = "clickwell-settings"
NAME_OK = re.compile(r"^[A-Za-z0-9_.-]+\.json$")


def conf_dir():
    return backends.CONF / "clickwell"


def export_data(version="?"):
    """settings.json (incl. debounce), lighting.json, hardware.json, profiles/remaps — every *.json we own."""
    files = {}
    d = conf_dir()
    for p in sorted(d.glob("*.json")) + sorted(d.glob("profiles/*.json")):
        try:
            files[str(p.relative_to(d))] = json.loads(p.read_text())
        except (OSError, ValueError):
            continue
    return {"format": FORMAT, "version": 1, "clickwell": version, "files": files}


def export_file(path, version="?"):
    data = export_data(version)
    with open(path, "w") as f:
        json.dump(data, f, indent=2)
    return sorted(data["files"])


def validate(data):
    """Raise ValueError with a human message if this isn't a Clickwell export."""
    if not isinstance(data, dict) or data.get("format") != FORMAT:
        raise ValueError("not a Clickwell settings file")
    if not isinstance(data.get("version"), int) or data["version"] > 1:
        raise ValueError("made by a newer Clickwell")
    files = data.get("files")
    if not isinstance(files, dict):
        raise ValueError("no settings inside")
    for name, val in files.items():
        parts = name.split("/")
        if not (len(parts) == 1 or (len(parts) == 2 and parts[0] == "profiles")) or not NAME_OK.match(parts[-1]):
            raise ValueError(f"bad file name {name!r}")
        if not isinstance(val, (dict, list)):
            raise ValueError(f"{name} is not a settings object")
    st = files.get("settings.json", {})
    if not isinstance(st, dict) or any(not isinstance(v, dict) for v in st.values()):
        raise ValueError("settings.json must map each mouse to its settings")
    return files


def load_file(path):
    with open(path) as f:
        try:
            data = json.load(f)
        except ValueError as e:
            raise ValueError(f"not valid JSON ({e})") from None
    return validate(data)


def summary(files):
    st = files.get("settings.json", {})
    return f"{len(files)} file(s), settings for {len(st)} mouse entr{'y' if len(st) == 1 else 'ies'}: " + \
        ", ".join(sorted(files))


def merge(old, new):
    """Per-device merge: device keys present in the import replace/extend those settings, others are kept."""
    if not isinstance(old, dict) or not isinstance(new, dict):
        return new
    out = dict(old)
    for k, v in new.items():
        out[k] = {**out[k], **v} if isinstance(out.get(k), dict) and isinstance(v, dict) else v
    return out


def import_files(files):
    d = conf_dir()
    for name, val in files.items():
        p = d / name
        p.parent.mkdir(parents=True, exist_ok=True)
        try:
            old = json.loads(p.read_text())
        except (OSError, ValueError):
            old = None
        tmp = p.with_suffix(".tmp")
        tmp.write_text(json.dumps(merge(old, val) if old is not None else val, indent=2))
        tmp.replace(p)
    return sorted(files)


def apply_now():
    """Push imported pointer settings to the desktop (and the debounce service). Returns error text or None."""
    state = backends.load_state()
    err = backends.detect().apply(state, "*") if state else None
    try:
        from .app import debounce_service
        debounce_service(state)
    except Exception:  # noqa: BLE001
        pass
    return err
