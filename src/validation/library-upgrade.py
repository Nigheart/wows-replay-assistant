"""在隔离目录中复制真实历史样本。仅在明确传入测试源时运行。"""
from pathlib import Path
import hashlib,json,sqlite3,os,shutil,subprocess,sys,tempfile

def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

def test(base,root):
    backup=root/'repBackup'
    backup.mkdir()
    src=root/'replays'
    src.mkdir()
    results={}
    old={}
    hashes=set()
    original=None
    for v in (24,31,32,37):
        name=f'WBR-Local-D{v}'
        data=base/name/'data'
        dest=root/name/'data'
        dest.mkdir(parents=True)
        ro=sqlite3.connect((data/'library.sqlite').as_uri()+'?mode=ro',uri=True)
        c=sqlite3.connect(dest/'library.sqlite')
        ro.backup(c)
        ro.close()
        s=json.loads(c.execute('select body from settings').fetchone()[0])
        original=Path(s['target'])
        assert original==base/'repBackup'
        s.update(source=str(src),target=str(backup))
        c.execute('update settings set body=?',[json.dumps(s)])
        c.execute('update policy set source=?',[str(src)])
        c.execute('update copies set path=replace(path,?,?)',(str(original),str(backup)))
        c.execute('delete from locations')
        c.execute('delete from transfers')
        hashes.update(h for h, in c.execute('select hash from objects'))
        for h,i in c.execute('select hash,result from analysis where result is not null'):
            assert len(i)==36 and Path(i).name==i
            f=data/'results'/i
            shutil.copytree(f,dest/'results'/i)
            results[h]=digest(f/'chunks/dataset.json')
        c.commit()
        c.close()
        old[dest/'library.sqlite']=digest(dest/'library.sqlite')
        if (data/'game-data').is_dir():
            shutil.copytree(data/'game-data',dest/'game-data')
    shutil.copytree(original/'WBR-Backups',backup/'WBR-Backups')
    original_files={p:(p.stat().st_size,p.stat().st_mtime_ns) for p in backup.rglob('*.wowsreplay')}
    print('old libraries',len(old),'backup files',len(original_files),'results',len(results),flush=True)
    for i,p in enumerate(list(original_files)[:20]):
        shutil.copyfile(p,src/f'{i}.wowsreplay')
    subprocess.run(['cargo','test','--locked','--release','-p','wbr-local','real_library_upgrade','--','--ignored','--nocapture'],env=dict(os.environ,WBR_LIBRARY_TEST=str(root)),check=True)
    assert all(digest(p)==value for p,value in old.items())
    assert all((p.stat().st_size,p.stat().st_mtime_ns)==value for p,value in original_files.items())
    final=backup/'WBR-Library'
    c=sqlite3.connect((final/'library.sqlite').as_uri()+'?mode=ro',uri=True)
    assert c.execute('pragma quick_check').fetchone()[0]=='ok'
    assert hashes.issubset({h for h, in c.execute('select hash from objects')})
    assert {h:digest(final/'results'/i/'chunks/dataset.json') for h,i in c.execute('select hash,result from analysis where result is not null')}==results
    print('verified old database hashes, unchanged backup timestamps, restored objects and results',len(hashes),len(results))
    c.close()

if __name__=='__main__':
    with tempfile.TemporaryDirectory(prefix='wbr-test-') as tmp:
        test(Path(sys.argv[1]).resolve(),Path(tmp).resolve())
