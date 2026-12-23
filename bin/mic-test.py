# Records from the desktop's microphone and says how good it is. Runs in the
# desktop, started by mic-test.ps1. Nothing that is recorded is kept.
import array,json,math,os,subprocess,sys,time
here=os.path.dirname(os.path.abspath(__file__)); mode=sys.argv[1]; t0=time.time()
say=lambda *a: print(f"[{time.time()-t0:5.1f}]",*a,flush=True)
run=lambda *a: subprocess.run(a,capture_output=True,text=True,env=dict(os.environ,LC_ALL="C")).stdout
source=run("pactl","get-default-source").strip()
say("default source:",source); say("in use before any recording:",bool(run("pactl","list","short","source-outputs").split("winarny-mic")[1:]))
def record(seconds,what=""):
    t=time.time(); p=subprocess.Popen(["parec","-d","winarny-mic","--raw","--format=s16le","--rate=48000","--channels=1","--latency-msec=20"],stdout=subprocess.PIPE)
    d=b""; first=None
    while time.time()-t<seconds:
        c=os.read(p.stdout.fileno(),4096)
        if not c: break
        if first is None and any(c): first=time.time()-t
        d+=c
    p.kill(); p.wait(); a=array.array("h"); a.frombytes(d[:len(d)//2*2])
    return a,first
def tone(a,what):
    i=next((i for i,x in enumerate(a) if abs(x)>4000),None)
    if i is None: return say(what,"FAILED: no tone, loudest",max(map(abs,a),default=0))
    a=a[i+9600:]                                    # the start may settle
    # A pure tone obeys x[n+1]+x[n-1] = 2cos(w)x[n]; a gap or click doesn't.
    k=2*math.cos(math.tau*440/48000); bad=[n for n in range(1,len(a)-1) if abs(a[n+1]+a[n-1]-k*a[n])>60]
    breaks=sum(1 for i,n in enumerate(bad) if i==0 or n-bad[i-1]>48)
    up=[n for n in range(1,len(a)) if a[n-1]<0<=a[n]]
    hz=(len(up)-1)*48000/(up[-1]-up[0]); say(what,f"{len(a)/48000:.1f} s, {hz:.2f} Hz, loudest {max(a)}, breaks {breaks}")
time.sleep(2)
if mode=="tone":
    a,first=record(12); say(f"first sound after {first*1000:.0f} ms" if first else "no sound"); tone(a,"recorded")
    time.sleep(2); a,first=record(3); tone(a,"recorded again")
    time.sleep(1); sys.stdout.flush()
    os.execvp("python3",["python3",here+"/browser.py","mic","media.navigator.permission.disabled=true","media.autoplay.default=0"])
elif mode=="drift":
    a,first=record(24); tone(a,"recorded")
elif mode=="real":
    a,first=record(4); r=math.sqrt(sum(x*x for x in a)/max(len(a),1))
    say(f"{len(a)/48000:.1f} s; first sound after",first and f"{first*1000:.0f} ms;",f"samples that aren't zero: {100*sum(1 for x in a if x)/max(len(a),1):.0f}%; average level {20*math.log10(r/32768) if r else -999:.0f} dB")
else:
    say("sources:",[l.split("\t")[1] for l in run("pactl","list","short","sources").splitlines()])
print("done",flush=True)