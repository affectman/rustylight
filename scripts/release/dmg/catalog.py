"""Read a small fresh HFS+ volume catalog, stamp and verify Finder metadata."""
from pathlib import Path
import struct,sys

def number(buf, off, size):
    return int.from_bytes(buf[off:off+size], 'big')

def inspect(path, stamp):
    disk=bytearray(Path(path).read_bytes())
    vh=disk[1024:1536]
    assert vh[:2]==b'H+'
    block=number(vh,40,4)
    fork=vh[272:352]
    extents=[(a*block,b*block) for a,b in struct.iter_unpack('>II',fork[16:]) if b]
    def at(addr,size):
        for physical,length in extents:
            if addr < length:
                assert addr+size<=length
                return physical+addr
            addr-=length
        raise ValueError('Unexpected overflow catalog extent')
    hdr=at(0,60)+14
    node_size=number(disk,hdr+18,2)
    leaf=number(disk,hdr+10,4)
    names={}
    while leaf:
        loc=at(leaf*node_size,node_size)
        assert disk[loc+8]==255
        for i in range(number(disk,loc+10,2)):
            key=loc+number(disk,loc+node_size-2*(i+1),2)
            parent=number(disk,key+2,4)
            length=number(disk,key+6,2)
            name=disk[key+8:key+8+2*length].decode('utf-16be')
            rec=key+((number(disk,key,2)+3)&~1)
            kind=number(disk,rec,2)
            if kind in (1,2): names[(parent,name)]=(rec,kind,number(disk,rec+8,4))
        leaf=number(disk,loc,4)
    root=names[1,'Rustylight']
    rootrec=root[0]
    assert root[1:]==(1,2)
    volicon=names[2,'.VolumeIcon.icns'][0]
    if stamp:
        flags=number(disk,rootrec+56,2)|0x0400
        disk[rootrec+56:rootrec+58]=flags.to_bytes(2,'big')
        disk[volicon+52:volicon+56]=b'icnC'
        link=names[2,'Applications'][0]
        assert number(disk,link+42,2)&0o170000==0o120000
        disk[link+42:link+44]=(0o120777).to_bytes(2,'big')
        Path(path).write_bytes(disk)
    assert number(disk,rootrec+56,2)&0x0400
    assert disk[volicon+52:volicon+56]==b'icnC'
    def find(path):
        q=(0,1,2)
        for name in path.split('/'): q=names[q[2],name]
        return q
    app='Rustylight.app/Contents'
    for folder in ('Rustylight.app',app,app+'/MacOS',app+'/Resources',app+'/_CodeSignature'):
        loc,kind,_=find(folder)
        assert kind==1 and number(disk,loc+42,2)&0o777==0o755,folder
    def read(name,mode):
        loc,kind,_=find(name)
        assert kind==2 and number(disk,loc+42,2)==mode,(name,oct(number(disk,loc+42,2)),oct(mode))
        data=loc+88
        size=number(disk,data,8)
        runs=(disk[a*block:(a+b)*block] for a,b in struct.iter_unpack('>II',disk[data+16:data+80]) if b)
        out=b''.join(runs)[:size]
        assert len(out)==size
        return out
    assert read('Applications',0o120777)==b'/Applications'
    assert read('.VolumeIcon.icns',0o100644)==read(app+'/Resources/Rustylight.icns',0o100644)
    for fn,mode in [('Info.plist',644),('MacOS/rustylight',755),('Resources/Rustylight.icns',644),('_CodeSignature/CodeResources',644)]:
        data=read(app+'/'+fn,0o100000|int(str(mode),8))
        assert data==(Path(sys.argv[3])/app/fn).read_bytes(),fn
    print('Verified HFS+ file contents, executable and directory modes, exact symlink and volume icon flags.')
inspect(sys.argv[1],sys.argv[2]=='stamp')
