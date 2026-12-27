"""构建时下载字段表。只读已校验的本地缓存，不上传回放或读取游戏账号。"""
from pathlib import Path
from urllib.request import urlopen
import json, gzip, hashlib, re, time
ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "game-data"
LOCK = json.loads(Path(__file__).with_name("fields.json").read_bytes())
KEYS = ("VERSION", "CLIENT_PUBLIC_RESULTS_INDICES", "COMMON_RESULTS",
        "CLIENT_VEH_INTERACTION_DETAILS", "PLAYER_PRIVATE_RESULTS_INDICES")

def read_table(folder, digest):
    if not re.fullmatch(r"[0-9.]+_[0-9]+", folder):
        raise ValueError(folder)
    build = folder.split("_")[1]
    cached = DATA / "constants" / (build + ".json")
    if cached.exists():
        raw = cached.read_bytes()
    else:
        url = f"https://raw.githubusercontent.com/landaire/wows-replay-data/main/{folder}/constants.json"
        for attempt in range(3):
            try:
                with urlopen(url, timeout=30) as resp:
                    raw = resp.read(8 << 20)
                break
            except OSError:
                if attempt == 2:
                    raise
                time.sleep(2 ** attempt)
    if hashlib.sha256(raw).hexdigest() != digest:
        raise ValueError(f"{folder} 字段表校验失败，请先核对上游变更")
    table = json.loads(raw)
    if str(table["VERSION"]["BUILD"]) != build:
        raise ValueError(folder)
    if not cached.exists():
        cached.write_bytes(raw)
    return build, {k:table[k] for k in KEYS if k in table}

def resource(key):
    local = DATA / key
    if not local.exists():
        url = f"https://raw.githubusercontent.com/landaire/wows-replay-data/main/common/{key[:2]}/{key[2:]}"
        with urlopen(url, timeout=120) as response:
            data = response.read(96 << 20)
        if not hashlib.sha256(data).hexdigest().startswith(key):
            raise ValueError("资源校验失败")
        local.write_bytes(data)
    if not hashlib.sha256(local.read_bytes()).hexdigest().startswith(key):
        raise ValueError("本地缓存校验失败")
    return local

def main():
    from names import messages
    import subprocess
    (DATA / "constants").mkdir(parents=True, exist_ok=True)
    tables = dict(read_table(k,v) for k,v in LOCK.items())
    params = resource("132bef89be7b90a0ff01")
    zh = dict(messages(resource("1c18c9dc35dcaeb775cd")))
    ja = dict(messages(resource("b151f06aa1fffcdf03c4")))
    catalog = json.loads(subprocess.check_output([
        "cargo","run","--quiet","--release","--locked","-p","wbr-core","--example","catalog","--",str(params)
    ],cwd=ROOT))
    for ship in catalog.values():
        key = "IDS_" + ship[1].upper()
        cn, jp = zh.get(key), ja.get(key)
        ship.extend([None, cn if cn!=key else None, jp if jp!=key else None])
    names = json.loads((ROOT/"src/shared/map-display-names.zh_sg.json").read_bytes())["maps"]
    keys = ["SPACES/"+k.upper() for k in names]
    maps = {k:zh.get("IDS_"+k) for k in keys if zh.get("IDS_"+k)!="IDS_"+k}
    (DATA/"maps.json").write_text(json.dumps(maps), encoding="utf8")
    payload = [catalog, {}, maps, tables]
    (DATA/"summary-compact.json.gz").write_bytes(gzip.compress(json.dumps(payload).encode(),mtime=0))
    print("已核对字段表",len(tables),"舰船",len(catalog))

if __name__=="__main__":
    main()
