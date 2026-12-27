"""按白名单生成个人免安装包。禁止把运行目录、测试回放和数据库归档。"""
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED
import re
import hashlib
import json
import tempfile

root=Path(__file__).resolve().parents[2]
release=root/'target/release'
assets=root/'game-data'
dist=root/'dist'
dist.mkdir(exist_ok=True)
product=json.loads((root/'src/local-app/product.json').read_bytes())
version=product['build']
dest=dist/f'WBR-Local-D{version}.zip'
files={name:release/name for name in ['wbr-local.exe','wbr-core-cli.exe']}
# 公开包不附带原始游戏数据或开发机资源。
if any((assets/key).exists() for key in ('terrain','icons')):
    raise SystemExit('请在未引入本机美术资源的干净目录构建')
files['licenses/wows-toolkit.txt']=root/'third_party/wows-toolkit/LICENSE'
# 放在旧版更新器接受的许可路径内。
notices = dist / 'notices.txt'
import subprocess
metadata=json.loads(subprocess.check_output(['cargo','metadata','--locked','--format-version','1','--filter-platform','x86_64-pc-windows-msvc'],cwd=root))
sources={pkg["name"]+" "+pkg["version"]: Path(pkg["manifest_path"]).parent for pkg in metadata["packages"] if pkg["source"]}
npm=root/'src/local-web'
for name, entry in json.loads((npm/'package-lock.json').read_bytes())['packages'].items():
    if name and not entry.get("dev") and (npm/name).is_dir():
        sources[name.split("node_modules/")[-1]+" "+entry['version']]=npm/name
with notices.open('w',encoding='utf8') as out:
    for path in [root/'LICENSE',root/'THIRD_PARTY.md',root/'src/replay-lite/LICENSE']:
        print(path.read_text(encoding='utf8'),file=out)
    for key,path in sorted(sources.items()):
        print("\n---",key,"---",file=out)
        for f in sorted(path.iterdir()):
            if f.is_file() and f.name.lower().startswith(('license','notice','copying','copyright')):
                print(f.read_text(encoding="utf8",errors="replace"),file=out)
files['licenses/replay-lite.txt']=notices
files['使用说明.txt']=root/'src/validation/portable.txt'
with tempfile.TemporaryDirectory(dir=dist) as tmp:
    archive=Path(tmp)/dest.name
    with ZipFile(archive,'w',compression=ZIP_DEFLATED,compresslevel=6) as z:
        manifest=dict(name=product["name"],version=version,files={k:hashlib.sha256(f.read_bytes()).hexdigest() for k,f in files.items()})
        z.writestr('release.json',json.dumps(manifest))
        for name,f in sorted(files.items()):
            z.write(f,name)
    with ZipFile(archive) as z:
        assert z.testzip() is None and set(z.namelist())==set(files)|{"release.json"}
    archive.replace(dest)
print(dest.name,dest.stat().st_size,hashlib.sha256(dest.read_bytes()).hexdigest())
