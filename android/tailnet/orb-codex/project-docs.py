"""Local and SSH vault operations use the same project-relative paths."""
import json,sys,os,hashlib,re,tempfile
from pathlib import Path
limit=2*1024*1024
def digest(b):return hashlib.sha256(b).hexdigest()
def read(p):
    if not p.is_file() or p.stat().st_size>limit:raise ValueError('File unavailable or larger than 2 MiB')
    return p.read_bytes()
def run(q):
    root=Path(q['root']).expanduser().resolve(strict=True)/'docs'
    if root.is_symlink():raise ValueError('Linked docs folders are excluded')
    op=q['action']
    if op in ('list','graph'):
        files=[]
        for d,dirs,names in os.walk(root):
            dirs[:]=sorted(x for x in dirs if not x.startswith('.') and not (Path(d)/x).is_symlink())
            for name in sorted(names):
                p=Path(d)/name
                if name.startswith('.') or p.suffix.lower() not in ('.md','.canvas') or p.is_symlink() or not p.is_file():continue
                links=[]; graph={}
                try:
                    text=read(p).decode()
                    if p.suffix.lower()=='.canvas':
                        canvas=json.loads(text)
                        nodes=canvas.get('nodes',[])
                        if op=='graph':
                            cards=[]
                            for n in nodes:
                                if n.get('type')=='group':continue
                                label=n.get('text') or n.get('file') or n.get('url') or n.get('label') or 'Untitled'
                                cards.append(dict(id=n['id'],label=label.strip()[:96],file=n.get('file')))
                            graph=dict(cards=cards,edges=[[e['fromNode'],e['toNode']] for e in canvas.get('edges',[])])
                        links=[n['file'] for n in nodes if n.get('type')=='file']
                        text='\n'.join(n.get('text','') for n in nodes)
                    links+=re.findall(r'\[\[([^\]|#\n]+)',text)+re.findall(r'\]\(([^)#\n]+)',text)
                except (OSError,KeyError,ValueError,TypeError,AttributeError):pass
                files.append(dict(**graph,path=p.relative_to(root).as_posix(),links=list(dict.fromkeys(x for x in links if isinstance(x,str) and len(x)<512))[:500]))
        return dict(files=files)
    rel=q['path']
    if not isinstance(rel,str) or not rel.lower().endswith(('.md','.canvas')):raise ValueError('Use a .md or .canvas path relative to docs')
    p=root
    for part in rel.split('/'):
        if not part or part.startswith('.') or '\\' in part:raise ValueError('Invalid note path')
        p=p/part
        if p.is_symlink():raise ValueError('Linked files are excluded')
    if op=='read':
        raw=read(p)
        return dict(path=rel,version=digest(raw),text=raw.decode())
    if op not in ('create','write'):raise ValueError('Unsupported note action')
    text=q.get('text','{"nodes":[],"edges":[]}' if rel.lower().endswith('.canvas') else '')
    data=text.encode()
    if len(data)>limit:raise ValueError('Limit is 2 MiB')
    if rel.lower().endswith('.canvas'):
        c=json.loads(text)
        for field in ('nodes','edges'):
            items=c.get(field,[])
            if not isinstance(items,list) or len(set(n['id'] for n in items))!=len(items):raise ValueError('Invalid canvas '+field)
        for n in c.get('nodes',[]):
            if not all(isinstance(n[k],(int,float)) for k in ('x','y','width','height')):raise ValueError('Invalid canvas dimensions')
    if op=='create':
        p.parent.mkdir(exist_ok=True,parents=True)
        with p.open('xb') as f:f.write(data)
    else:
        with tempfile.NamedTemporaryFile(dir=p.parent,delete=False) as f:
            try:
                f.write(data);f.flush()
                os.fchmod(f.fileno(),p.stat().st_mode & 0o777)
                if digest(read(p))!=q.get('version'):raise ValueError('File changed. Reopen it before saving.')
                os.replace(f.name,p)
            finally:Path(f.name).unlink(missing_ok=True)
    return dict(path=rel,version=digest(data))
try:print(json.dumps(run(json.load(sys.stdin)),ensure_ascii=False))
except Exception as e:print(json.dumps(dict(error=str(e)[:320])))
