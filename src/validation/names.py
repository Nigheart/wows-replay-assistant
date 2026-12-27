"""从本机游戏 texts 目录生成网页版同优先级的地图名称表。"""
from pathlib import Path
import struct,sys,json

def messages(path):
    data=path.read_bytes()
    magic,_,count,ids,values=struct.unpack_from('<5I',data)
    if magic!=0x950412de:
        raise ValueError('无法识别游戏语言文件')
    def field(table,i):
        size,start=struct.unpack_from('<II',data,table+i*8)
        return data[start:start+size].decode('utf8')
    for i in range(count):
        key=field(ids,i)
        if key.startswith('IDS_') and not key.endswith('_DESCR'):
            value=field(values,i)
            if value and value!=key:
                yield key,value

def maps(path):
    return ((k[4:],v) for k,v in messages(path) if k.startswith("IDS_SPACES/"))

if __name__=='__main__':
    result={}
    for lang in ('zh_cn','zh_sg'):
        path=Path(sys.argv[1])/lang/'LC_MESSAGES/global.mo'
        if path.exists():result.update(maps(path))
    assert result['SPACES/14_ATLANTIC']=='大西洋'
    print('地图词条',len(result))
    (Path(__file__).resolve().parents[2]/'game-data/maps.json').write_text(json.dumps(result,ensure_ascii=False),encoding='utf8')
