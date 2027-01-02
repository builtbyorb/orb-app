"""Runs as the desktop user inside the selected Webtop, with JSON on stdin."""
import os,sys,json,subprocess,re,base64,time
if os.path.isfile('/config/.XDG/Xauthority'):
    os.environ['XAUTHORITY']='/config/.XDG/Xauthority'
def x(*args):
    return subprocess.check_output(['xdotool',*map(str,args)],text=True,timeout=8).strip()
def run(q):
    action=q['action']
    w,h=map(int,x('getdisplaygeometry').split())
    scale=min(1,1600/w,1100/h)
    width,height=max(1,round(w*scale)),max(1,round(h*scale))
    def point(a,b):
        i,j=q[a],q[b]
        if type(i)!=int or type(j)!=int or not (0<=i<width and 0<=j<height):
            raise ValueError('Point outside screenshot. Take a new screenshot.')
        return round(i*w/width), round(j*h/height)
    if action in ('click','move','drag'):
        i,j=point('x','y')
        x('mousemove',i,j)
        if action=='click':
            button={'left':1,'middle':2,'right':3}[q.get('button','left')]
            x('click','--repeat',2 if q.get('double') else 1,button)
        if action=='drag':
            a,b=point('toX','toY')
            x('mousedown',1)
            try:
                for k in range(1,13):
                    x('mousemove',round(i+(a-i)*k/12),round(j+(b-j)*k/12))
                    time.sleep(.02)
            finally:x('mouseup',1)
    elif action=='scroll':
        if 'x' in q:x('mousemove',*point('x','y'))
        dy=q['delta']
        if type(dy)!=int or not 1<=abs(dy)<=30:raise ValueError('Use 1 to 30 scroll steps')
        x('click','--repeat',abs(dy),5 if dy>0 else 4)
    elif action=='key':
        if not re.fullmatch(r'[a-zA-Z0-9_]{1,32}(\+[a-zA-Z0-9_]{1,32}){0,5}',q['key']):raise ValueError('Use one shortcut such as ctrl+l')
        x('key','--clearmodifiers',q['key'])
    elif action=='type':
        text=q['text']
        if not isinstance(text,str) or not 0<len(text)<=4000: raise ValueError('Use 1–4000 characters')
        subprocess.run(['xdotool','type','--clearmodifiers','--delay','1','--file','-'],input=text,text=True,timeout=15,check=True)
    elif action not in ('screenshot','status'):raise ValueError('Unsupported desktop action')
    result=dict(action=action,width=width,height=height)
    if action=='screenshot':
        import gi
        gi.require_version('Gdk','3.0')
        from gi.repository import Gdk,GdkPixbuf
        pix=Gdk.pixbuf_get_from_window(Gdk.get_default_root_window(),0,0,w,h)
        if scale<1:pix=pix.scale_simple(width,height,GdkPixbuf.InterpType.BILINEAR)
        result['image']=base64.b64encode(pix.save_to_bufferv('jpeg',['quality'],['88'])[1]).decode()
    return result
try:print(json.dumps(run(json.load(sys.stdin))))
except Exception as e:print(json.dumps(dict(error=str(e)[:240])))
