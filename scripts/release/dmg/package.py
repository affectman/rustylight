"""Build and verify a macOS 13+ arm64 installer from a Rustylight release executable.

Run on Windows after the cross-build (scripts/release/build-macos-dmg.ps1 does both):

    python -I scripts/release/dmg/package.py <rustylight Mach-O> <out.dmg> [--rcodesign <exe>]

It stages Rustylight.app, signs it ad hoc with rcodesign and checks the signature,
then packs the DMG in a throwaway container of the toolbox image (Dockerfile next
to this file, built on demand and tagged with a hash of this directory) and
checks the result again with 7-Zip. Work files go to target/macos-dmg.
"""
import argparse, hashlib, os, pathlib, plistlib, shutil, struct, subprocess, sys, tempfile
from pathlib import Path

KIT=Path(__file__).resolve().parent
ROOT=KIT.parents[2]
WORK=ROOT/'target/macos-dmg'
ID='dev.rustylight.client'
EXEC='rustylight'
APP='Rustylight.app'
# Everything the signature seals under Contents/Resources: the Finder icon, the license
# and the third-party notices.
RESOURCES=('Rustylight.icns','LICENSE.txt','THIRD-PARTY-NOTICES.txt')

def check_macho(m):
    magic,cpu,_,filetype,ncmds,size=struct.unpack_from('<6I',m)
    assert (magic,cpu,filetype)==(0xfeedfacf,0x100000c,2), 'expected arm64 macOS MH_EXECUTE'
    p=32
    dylibs=[]
    cs=None
    platform=None
    for _ in range(ncmds):
        cmd,n=struct.unpack_from('<II',m,p)
        assert n>=8 and p+n<=32+size
        if cmd==0x32:
            platform,minimum,sdk=struct.unpack_from('<III',m,p+8)
            assert platform==1 and minimum==0x0d0000,('unexpected build platform or minimum',platform,hex(minimum))
        if cmd in (0xc,0x80000018,0x8000001f,0x80000023):
            name_offset=struct.unpack_from('<I',m,p+8)[0]
            lib=m[p+name_offset:p+n].split(b'\0',1)[0].decode()
            assert lib.startswith(('/usr/lib/','/System/Library/Frameworks/')),('non-system dylib',lib)
            dylibs.append(lib)
        if cmd==0x1d:
            cs=struct.unpack_from('<II',m,p+8)
        p+=n
    assert p==32+size and platform==1 and cs
    return cs,dylibs

def check_signed(contents):
    info=(contents/'Info.plist').read_bytes()
    plist=plistlib.loads(info)
    assert plist['CFBundleExecutable']==EXEC and plist['CFBundleIdentifier']==ID and plist['CFBundleIconFile']=='Rustylight.icns'
    m=(contents/'MacOS'/EXEC).read_bytes()
    (start,siglen),libs=check_macho(m)
    sig=m[start:start+siglen]
    magic,length,count=struct.unpack_from('>III',sig)
    assert magic==0xfade0cc0 and 0<length<=len(sig)
    blobs={}
    for i in range(count):
        slot,off=struct.unpack_from('>II',sig,12+8*i)
        length=struct.unpack_from('>I',sig,off+4)[0]
        assert off+length<=len(sig)
        blobs[slot]=sig[off:off+length]
    cd=blobs[0]
    magic,_,_,flags,hashoff,idoff,negslots,nslots,limit=struct.unpack_from('>9I',cd)
    digestsize,algorithm,_,shift=cd[36:40]
    assert magic==0xfade0c02 and flags&2 and (algorithm,digestsize)==(2,32) and 12<=shift<=16
    assert cd[idoff:].split(b'\0',1)[0]==ID.encode() and start==limit and negslots>=3
    page=1<<shift
    def verify(slot,data):
        h=hashoff+slot*32
        assert hashlib.sha256(data).digest()==cd[h:h+32],('invalid signature',slot)
    assert nslots==(limit+page-1)//page
    for i in range(nslots): verify(i,m[i*page:min((i+1)*page,limit)])
    res=(contents/'_CodeSignature/CodeResources').read_bytes()
    verify(-1,info); verify(-2,blobs[2]); verify(-3,res)
    resources=plistlib.loads(res)['files2']
    assert set(resources)=={f'Resources/{name}' for name in RESOURCES},sorted(resources)
    for name in RESOURCES:
        data=(contents/'Resources'/name).read_bytes()
        assert hashlib.sha256(data).digest()==resources[f'Resources/{name}']['hash2'],('invalid resource',name)
    icon=(contents/'Resources/Rustylight.icns').read_bytes()
    assert icon[:4]==b'icns' and int.from_bytes(icon[4:8],'big')==len(icon)
    print(f'Ad-hoc SHA256 CodeDirectory: verified {nslots} code pages, Info.plist, Requirements, CodeResources and {len(RESOURCES)} resources.',flush=True)
    print(f'ARM64 macOS 13.0, {len(libs)} system dylibs/frameworks only.',flush=True)

def toolbox(docker):
    """The toolbox image for this exact kit, built if this machine lacks it."""
    digest=hashlib.sha256()
    for name in ('Dockerfile','pack.sh','catalog.py','libdmg-hfsplus-7ac55ec.tar.gz'):
        digest.update(name.encode()+b'\0'+(KIT/name).read_bytes().replace(b'\r\n',b'\n'))
    image=f'rustylight-dmg-toolbox:{digest.hexdigest()[:12]}'
    if subprocess.run([docker,'image','inspect',image],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL).returncode:
        subprocess.run([docker,'build','-t',image,str(KIT)],check=True)
    return image

def tool(name, fallback):
    found=shutil.which(name)
    if found: return found
    if fallback.is_file(): return str(fallback)
    raise SystemExit(f'{name} not found')

def run():
    a=argparse.ArgumentParser()
    a.add_argument('binary',type=Path)
    a.add_argument('out',type=Path)
    a.add_argument('--rcodesign',type=Path,help='rcodesign.exe (default: under %%TEMP%%/rustyshine-mac-compile/sign)')
    ns=a.parse_args()
    exe=ns.binary.resolve(strict=True)
    out=ns.out.resolve()
    signer=ns.rcodesign or next((Path(os.environ['TEMP'])/'rustyshine-mac-compile/sign').rglob('rcodesign.exe'))
    docker=tool('docker',Path(os.environ['ProgramFiles'])/'Docker/Docker/resources/bin/docker.exe')
    sevenzip=tool('7z',Path(os.environ['ProgramFiles'])/'7-Zip/7z.exe')
    image=toolbox(docker)
    WORK.mkdir(parents=True,exist_ok=True)
    stage=Path(tempfile.mkdtemp(dir=WORK,prefix='stage-'))
    try:
        src=ROOT/'clients/desktop/packaging/macos'
        app=stage/APP; contents=app/'Contents'
        for name in ('MacOS','Resources'): (contents/name).mkdir(parents=True)
        shutil.copyfile(exe,contents/'MacOS'/EXEC)
        shutil.copyfile(src/'Info.plist',contents/'Info.plist')
        shutil.copyfile(src/'Rustylight.icns',contents/'Resources/Rustylight.icns')
        shutil.copyfile(ROOT/'LICENSE',contents/'Resources/LICENSE.txt')
        subprocess.run([sys.executable,'-I',str(ROOT/'scripts/package-notices.py'),'aarch64-apple-darwin',
                        str(contents/'Resources/THIRD-PARTY-NOTICES.txt')],check=True)
        subprocess.run([str(signer),'sign',app],check=True)
        check_signed(contents)
        subprocess.run([docker,'run','--rm','-v',f'{WORK.as_posix()}:/work',image,
                        'bash','/kit/pack.sh',stage.name,f'{stage.name}/candidate.dmg'],check=True)
        temp=stage/'candidate.dmg'
        subprocess.run([sevenzip,'t','-bd',str(temp)],check=True,stdout=subprocess.DEVNULL)
        assert temp.read_bytes()[-512:-508]==b'koly','missing UDIF trailer'
        out.parent.mkdir(parents=True,exist_ok=True)
        shutil.move(temp,out)
    finally:
        shutil.rmtree(stage,ignore_errors=True)
    digest=hashlib.sha256(out.read_bytes()).hexdigest()
    print(f'{out}: {out.stat().st_size} bytes, sha256={digest}',flush=True)

if __name__=='__main__': run()
