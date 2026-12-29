"""Record how the installed Codex draws pasted texts (issue #2997).

Usage: codex_pasted_text_record.py OUT ROWS COLS TEXTS CODEX [--untinted]

TEXTS is a JSON file with a `texts` object of name to text, as each
`tests/fixtures/codex-inbox/release-*/codex-*-pasted-*.json` is. Writes OUT.bin
and OUT.json, and leaves OUT.home, a home of its own whose model provider needs
no login and answers nothing. With `--untinted` Codex's question for the
terminal's colours goes unanswered. No Enter is sent, so no model runs. Needs `pyte`.
"""
import os,pty,sys,time,select,struct,fcntl,termios,signal,json,pyte
out,rows,cols=sys.argv[1],int(sys.argv[2]),int(sys.argv[3])
tinted="--untinted" not in sys.argv  # whether the terminal answers for its colours
texts=list(json.load(open(sys.argv[4]))['texts'].items())
root=out+'.home'; os.makedirs(root+'/.codex',exist_ok=True); os.makedirs(root+'/work',exist_ok=True)
open(root+'/.codex/config.toml','w').write('''model="gpt-test"
model_provider="mock"
check_for_update_on_startup=false
[model_providers.mock]
name="mock"
base_url="http://127.0.0.1:9/v1"
wire_api="responses"
[projects."%s/work"]
trust_level="trusted"
'''%root)
pid,fd=pty.fork()
if pid==0:
    os.chdir(root+'/work')
    os.execve(sys.argv[5],['codex'],{'HOME':root,'CODEX_HOME':root+'/.codex','PATH':os.environ['PATH'],'TERM':'xterm-256color','LANG':'C.UTF-8'})
fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack('HHHH',rows,cols,0,0))
scr=pyte.Screen(cols,rows); scr.write_process_input=lambda d: os.write(fd,d.encode())
st=pyte.ByteStream(scr); raw=bytearray()
def pump(t):
    end=time.time()+t
    while time.time()<end:
        if select.select([fd],[],[],.05)[0]:
            try: d=os.read(fd,65536)
            except OSError: print('EXIT'); return
            raw.extend(d)
            if tinted and b"\x1b]11;?" in d: os.write(fd,b'\x1b]11;rgb:0000/0000/0000\x1b\\')
            if tinted and b"\x1b]10;?" in d: os.write(fd,b'\x1b]10;rgb:ffff/ffff/ffff\x1b\\')
            if b'\x1b[?u' in d: os.write(fd,b'\x1b[?0u')
            if b'\x1b[c' in d: os.write(fd,b'\x1b[?62;c')
            try: st.feed(d)
            except Exception as e: print('pyte',e)
def show(n):
    print('=====',n,'cursor',(scr.cursor.y,scr.cursor.x))
    for i,l in enumerate(scr.display):
        if l.strip(): print('%2d|%s|'%(i,l.rstrip()))
pump(8); show('start')
index=[]
for n,t in texts:
    a=len(raw); os.write(fd,b'\x1b[200~'+t.encode()+b'\x1b[201~'); pump(1.2)
    show(n+' chars=%d'%len(t)); index.append({'name':n,'text':t,'from':a,'to':len(raw)})
    os.write(fd,b'\x03'); pump(1.2)
show('end')
cut=raw.index(b'\x1b[?1049h')  # what comes before can name this directory
ends=[p['to']-cut for p in index]+[len(raw)-cut]
open(out+'.bin','wb').write(raw[cut:])
json.dump({'rows':rows,'cols':cols,'edges':[],'read_lens':[b-a for a,b in zip([0]+ends,ends) if b>a],
    'points':{p['name']:p['to']-cut for p in index},'texts':{p['name']:p['text'] for p in index}},
    open(out+'.json','w'),ensure_ascii=False,indent=1)
os.kill(pid,signal.SIGKILL)
