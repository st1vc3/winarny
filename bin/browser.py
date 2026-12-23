# Drives Firefox inside the desktop, over its own Marionette interface, and
# prints what it finds. For development; bin/browser-test.ps1 starts it.
import base64,json,os,shutil,socket,subprocess,sys,time
here=os.path.dirname(os.path.abspath(__file__)); work=os.path.expanduser("~/.local/share/winarny/browser-test")
parts=sys.argv[1].split(","); prof=work+"/profile"; shutil.rmtree(prof,ignore_errors=True); os.makedirs(prof)
prefs={"browser.preonboarding.enabled":False,"browser.aboutwelcome.enabled":False,"browser.shell.checkDefaultBrowser":False,"datareporting.policy.dataSubmissionEnabled":False,
 "toolkit.telemetry.reportingpolicy.firstRun":False,"media.autoplay.default":0,"browser.startup.page":0}
for p in sys.argv[2:]: k,v=p.split("="); prefs[k]=json.loads(v)
open(prof+"/user.js","w").write("".join(f"user_pref({json.dumps(k)},{json.dumps(v)});\n" for k,v in prefs.items()))
os.environ.setdefault("LINES_SHOWN","12"); os.environ["LOG_LINES"]=os.environ.get("LOG_LINES","va-?api,hardware,hw ,dmabuf,libva").replace(",","|"); env=dict(os.environ,MOZ_LOG=os.environ.get("LOGS","PlatformDecoderModule:4,FFmpegVideo:4"),MOZ_LOG_FILE=work+"/moz.log",MOZ_REMOTE_ALLOW_SYSTEM_ACCESS="1")
os.system(f"rm -f {work}/moz.log*")
t0=time.time(); say=lambda k,v: print(f"[{time.time()-t0:5.1f}] {k}: {v if isinstance(v,str) else json.dumps(v)}",flush=True)
ff=subprocess.Popen(["firefox","--profile",prof,"--no-remote","--marionette","--remote-allow-system-access","about:blank"],env=env,stdout=open(work+"/firefox.log","w"),stderr=subprocess.STDOUT)
while True:
    try: s=socket.create_connection(("127.0.0.1",2828),30); break
    except OSError:
        if time.time()-t0>25: sys.exit("no answer from firefox")
        time.sleep(.1)
def recv():
    n=b""
    while (c:=s.recv(1))!=b":":
        if not c: sys.exit("firefox went away")
        n+=c
    d=b""
    while len(d)<int(n): d+=s.recv(int(n)-len(d))
    return json.loads(d)
recv(); num=0
def cmd(name,**p):
    global num; num+=1; m=json.dumps([0,num,name,p]).encode(); s.sendall(str(len(m)).encode()+b":"+m); r=recv()
    if r[2]: raise RuntimeError(r[2]["error"]+": "+r[2]["message"][:300])
    return r[3]
def js(code,*a): return cmd("WebDriver:ExecuteAsyncScript",script="const done=arguments[arguments.length-1];(async()=>{"+code+"})().then(done,e=>done('error '+e))",args=list(a))["value"]
def chrome(code):
    cmd("Marionette:SetContext",value="chrome")
    try: return js(code)
    finally: cmd("Marionette:SetContext",value="content")
def shot(name):
    if not shutil.which("grim"): return say("screenshot","skipped, grim is not installed")
    subprocess.run(["grim","-s","0.4",f"{here}/browser-{name}.png"])
cmd("WebDriver:NewSession",capabilities={"alwaysMatch":{"pageLoadStrategy":"normal"}}); cmd("WebDriver:SetTimeouts",script=20000,pageLoad=20000)
say("started",f"{time.time()-t0:.1f} s")
page="file://"+here+"/browser.html"
def part(name,run):
    if name in parts:
        try: run()
        except Exception as e: say(name,f"FAILED {e}")
def support():
    g=chrome("const {Troubleshoot}=ChromeUtils.importESModule('resource://gre/modules/Troubleshoot.sys.mjs');const x=await Troubleshoot.snapshot();const g=x.graphics;return {sandbox:x.sandbox,c:g.windowLayerManagerType,gl:g.webgl1Renderer,gl2:g.webgl2Renderer,drv:g.adapterDescription,dv:g.driverVersion,gpu:g.webgpuDefaultAdapter&&g.webgpuDefaultAdapter.name,proto:g.windowProtocol,desk:g.desktopEnvironment,codecs:g.codecSupportInfo||x.media.codecSupportInfo,log:g.featureLog.features.filter(f=>f.status!='available').map(f=>[f.name,f.status,...f.log.map(l=>l.message||l.failureId||l.status)].join(' / ')),fail:g.failures}")
    if isinstance(g,str): say("support",g)
    else:
        for k,v in g.items():
            if k=="codecs": v=", ".join(x for x in v.split("\n") if "HW" in x) or "no hardware decoding"
            if k=="log": v=[x[:110] for x in v if x.split(" / ")[0] in ("HW_COMPOSITING","OPENGL_COMPOSITING","WEBRENDER","DMABUF","HARDWARE_VIDEO_DECODING","DMABUF_WEBGL","ACCELERATED_CANVAS2D")]
            if k in ("c","gl2","codecs","log","fail"): say("  "+k,v)
RAF="const n=[];await new Promise(r=>{const f=t=>{n.push(t);draw&&draw(t);t-n[0]<4000?requestAnimationFrame(f):r()};requestAnimationFrame(f)});const d=n.slice(1).map((t,i)=>t-n[i]).sort((a,b)=>a-b);return {fps:Math.round((n.length-1)*1000/(n.at(-1)-n[0])),median_ms:d[d.length>>1],p99_ms:d[Math.floor(d.length*.99)],max_ms:d.at(-1),size:[innerWidth*devicePixelRatio,innerHeight*devicePixelRatio]};"
def typing():
    cmd("WebDriver:Navigate",url=page); js("t.focus()"); say("typing","ready"); js("for(let i=0;i<190&&!got.wheel;i++)await new Promise(r=>setTimeout(r,100));await new Promise(r=>setTimeout(r,1000))")
    say("typing",js("return {text:t.value,...got,scrolled:scrollY}")); shot("typing")
def drawing():
    cmd("WebDriver:Navigate",url=page)
    say("scrolling page",js("const draw=t=>scrollTo(0,(t*2)%4000);"+RAF))
    say("webgl",js("const c=document.body.appendChild(document.createElement('canvas'));c.width=innerWidth*devicePixelRatio;c.height=innerHeight*devicePixelRatio;const g=c.getContext('webgl2');if(!g)return 'none';const e=g.getExtension('WEBGL_debug_renderer_info');const draw=t=>{g.clearColor(Math.sin(t/300)/2+.5,.3,.5,1);g.clear(16384)};const r=await(async()=>{"+RAF+"})();return {...r,gpu:g.getParameter(e?e.UNMASKED_RENDERER_WEBGL:g.RENDERER)}"))
VIDEO="const v=arguments[0];const m=[];const cb=(n,i)=>{m.push([n,i.presentedFrames]);v.requestVideoFrameCallback(cb)};v.requestVideoFrameCallback(cb);const q0=v.getVideoPlaybackQuality(),a=v.currentTime,t=performance.now();await new Promise(r=>setTimeout(r,6000));const q=v.getVideoPlaybackQuality();const s=(performance.now()-t)/1000;return {size:[v.videoWidth,v.videoHeight],played_s:+(v.currentTime-a).toFixed(2),of_s:+s.toFixed(2),frames:q.totalVideoFrames-q0.totalVideoFrames,dropped:q.droppedVideoFrames-q0.droppedVideoFrames,callbacks:m.length,put_on_screen:m.at(-1)[1]-m[0][1],longest_gap_ms:Math.round(Math.max(...m.slice(1).map((x,i)=>x[0]-m[i][0]))),error:v.error&&v.error.message}"
def webgl():
    for w,h in ((3798,1945),(1280,720)):
        cmd("WebDriver:Navigate",url=page)
        say(f"canvas {w}x{h}",js("const c=document.body.appendChild(document.createElement('canvas'));c.width=arguments[0];c.height=arguments[1];const g=c.getContext('webgl2');const draw=t=>{g.clearColor(Math.sin(t/300)/2+.5,.3,.5,1);g.clear(16384)};"+RAF,w,h))
def bar():
    cmd("WebDriver:Navigate",url=page)
    say("bar",js("const c=document.body.appendChild(document.createElement('canvas'));c.width=innerWidth*devicePixelRatio;c.height=innerHeight*devicePixelRatio;const g=c.getContext('webgl2');let f=0;const draw=t=>{g.disable(g.SCISSOR_TEST);g.clearColor(.05,.05,.05,1);g.clear(16384);g.enable(g.SCISSOR_TEST);g.scissor(f++*12%c.width,0,60,c.height);g.clearColor(1,1,1,1);g.clear(16384)};"+RAF.replace("4000","7000")))
def video(f):
    cmd("WebDriver:Navigate",url=page)
    if "LAYER" in os.environ: js("const d=document.body.appendChild(document.createElement('div'));d.style='position:fixed;z-index:9;left:13vw;right:0;bottom:0;height:10vh;color:#fff;background:linear-gradient(transparent,#0008)';d.textContent='controls';d.animate([{opacity:1},{opacity:.3}],{duration:900,iterations:Infinity})")
    if "FULL" in os.environ:
        js("const b=document.body.appendChild(document.createElement('button'));b.id='full';b.style='position:fixed;z-index:99;left:0;top:0';b.onclick=()=>{document.documentElement.requestFullscreen();b.remove()}")
        cmd("WebDriver:ElementClick",id=list(cmd("WebDriver:FindElement",using="css selector",value="#full")["value"].values())[0]); time.sleep(1)
    say(f,js("const v=document.createElement('video');v.src=arguments[0];document.body.append(v);await v.play();await new Promise(r=>setTimeout(r,1000));return await (async function(){"+VIDEO+"})(v)","file://"+work+"/"+f)); shot(f.split(".")[0])
MSE="""const S=window.S={q:'2160',last:'',next:0,files:{}};const wait=ms=>new Promise(r=>setTimeout(r,ms));
for(const q of ['2160','1080','720']){const b=await(await fetch('stream-'+q+'.mp4')).arrayBuffer(),d=new DataView(b),f={parts:[]};let at=0,from=0;
 while(at<b.byteLength){const n=d.getUint32(at),k=String.fromCharCode(...new Uint8Array(b,at+4,4));if(k=='moof'){if(!f.init)f.init=b.slice(0,at);from=at}at+=n;if(k=='mdat')f.parts.push(b.slice(from,at))}S.files[q]=f}
const v=S.v=document.querySelector('video'),ms=new MediaSource();v.src=URL.createObjectURL(ms);await new Promise(r=>ms.onsourceopen=r);
const sb=ms.addSourceBuffer('video/mp4; codecs="av01.0.13M.08"');ms.duration=3600;let chain=Promise.resolve();
const op=f=>chain=chain.then(()=>new Promise((r,no)=>{sb.onupdateend=r;sb.onerror=()=>no('append failed');f();if(!sb.updating)r()}));
S.jump=async s=>{const t=performance.now();S.hold=1;await chain;v.currentTime=s;await op(()=>sb.remove(0,3600));S.next=Math.floor(s/2);S.last='';S.hold=0;await new Promise(r=>v.requestVideoFrameCallback(function f(n,i){Math.abs(i.mediaTime-s)<3?r():v.requestVideoFrameCallback(f)}));return Math.round(performance.now()-t)};
S.quality=async q=>{const t=performance.now();S.hold=1;await chain;S.q=q;S.next=Math.floor(v.currentTime/2)+2;await op(()=>sb.remove(S.next*2,3600));S.hold=0;while(v.videoHeight!=q&&performance.now()-t<12000)await wait(50);return Math.round(performance.now()-t)};
(async()=>{for(;;){await wait(100);while(!S.hold&&S.next*2<v.currentTime+20){const n=S.next++,q=S.q;if(S.last!=q){S.last=q;await op(()=>sb.appendBuffer(S.files[q].init))}await op(()=>{sb.timestampOffset=Math.floor(n/30)*60});await op(()=>sb.appendBuffer(S.files[q].parts[n%30]));if(v.currentTime>16)await op(()=>sb.remove(0,v.currentTime-15))}}})().catch(e=>S.error=''+e);
await v.play();return Object.values(S.files).map(f=>f.parts.length)"""
def mse():
    # Streams the clips of bin/clips.sh in pieces, as YouTube does, with jumps and quality
    # changes, then plays on. MSE_STEPS=0 leaves those out; MSE_SECONDS=<how long>.
    web=subprocess.Popen([sys.executable,"-m","http.server","8123","--bind","127.0.0.1","-d",work],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL); time.sleep(.5)
    try:
        open(work+"/mse.html","w").write("<!doctype html><body style='margin:0;background:#000'><button style='position:fixed;z-index:9' onclick='v.requestFullscreen();this.remove()'>full</button><video id=v muted style='width:100vw;height:100vh'></video>")
        cmd("WebDriver:Navigate",url="http://127.0.0.1:8123/mse.html"); say("pieces",js(MSE))
        cmd("WebDriver:ElementClick",id=list(cmd("WebDriver:FindElement",using="css selector",value="button")["value"].values())[0]); time.sleep(1.5)
        def watch(name,s): say(name,js(VIDEO.replace("6000",str(s*1000)).replace("error:v","fault:window.S.error,at:Math.round(v.currentTime),full:!!document.fullscreenElement,error:v").replace("arguments[0]","window.S.v")))
        watch("4K",5)
        if os.environ.get("MSE_STEPS","1")!="0":
            for j in (120,300,61,1805,33): say(f"jump to {j} s, ms until the picture is there",js("return await S.jump(arguments[0])",j)); watch("  then",3)
            for q in ("1080","720","2160","720","2160"): say(f"quality {q}, ms until it shows",js("return await S.quality(arguments[0])",q)); watch("  then",3)
            say("decoders",decoders())
        left=int(os.environ.get("MSE_SECONDS","0"))
        while left>0: watch("4K",min(15,left)); left-=15
        say("decoders",decoders())
    finally: web.kill()
def web():
    for u in ["https://en.wikipedia.org/wiki/Arch_Linux","https://archlinux.org/"]:
        t=time.time(); cmd("WebDriver:Navigate",url=u); say(u,{"load_s":round(time.time()-t,1),"title":js("return document.title"),"scroll":js("const draw=t=>scrollTo(0,(t*1.5)%(document.documentElement.scrollHeight-innerHeight));"+RAF)}); shot("web")
def medusae():
    t=time.time(); cmd("WebDriver:Navigate",url="https://milcktoast.com/medusae/"); say("medusae",f"loaded in {time.time()-t:.1f} s"); time.sleep(4)
    r=js("const draw=0;const c=[...document.querySelectorAll('canvas')].map(c=>[c.width,c.height]);const r=await(async()=>{"+RAF+"})();return {...r,canvas:c}"); say("medusae",r); shot("medusae")
def stills():
    # One picture of each format, as it is on the screen; compare two runs, STILLS=gpu and STILLS=cpu.
    out=f"{work}/stills-{os.environ.get('STILLS','gpu')}"; shutil.rmtree(out,ignore_errors=True); os.makedirs(out); d=os.path.dirname(work)+"/video-test/"
    for f in sorted(os.listdir(d)):
        if f.endswith((".mp4",".webm")) and os.environ.get("ONLY","") in f:
            cmd("WebDriver:Navigate",url=page)
            say(f,js("const v=document.createElement('video');v.muted=true;v.src=arguments[0];document.body.append(v);await v.play();v.pause();v.currentTime=.51;await new Promise(r=>v.onseeked=r);await new Promise(r=>setTimeout(r,500));return v.error?v.error.message:[v.videoWidth,v.videoHeight,v.currentTime]","file://"+d+f)); subprocess.run(["grim",f"{out}/{f}.png"])
def killed():
    # The decoder goes away in the middle of a video.
    import threading
    threading.Timer(4.5,lambda: say("killed the decoder",str(os.system("pkill -KILL -P $(pgrep -xo winarny-video)")))).start()
    video("v1080.mp4"); video("v1080.mp4")
def decoders():
    # What Firefox logged since the last call: GPU or CPU, and giving up on the GPU.
    n=subprocess.run(f"cat {work}/moz.log* | grep -aoE 'FFmpegVideoDecoder::FFmpegVideoDecoder MIME [^ ]+|IsHardwareAccelerated=[a-z]+|switching back to SW|decoded late [0-9]+' | sort | uniq -c | sort -rn | grep -v 'late [1-9]$' | head -8",shell=True,capture_output=True,text=True).stdout
    return "; ".join(" ".join(l.split()) for l in n.splitlines())
def youtube():
    # YT=<video id>, YT_SECONDS=<how long to watch>. Signed out, with only necessary cookies.
    # Some of the page may load forever; the video doesn't wait for that.
    chrome("const answers={};Services.obs.addObserver({observe(s){try{s.QueryInterface(Ci.nsIHttpChannel);if(/googlevideo/.test(s.URI.host)){const k=s.responseStatus+(s.responseStatus==200?' ok':' '+s.responseStatusText);answers[k]=(answers[k]||0)+1;Services.prefs.setStringPref('winarny.answers',JSON.stringify(answers))}}catch(e){}}},'http-on-examine-response');return 1")
    cmd("WebDriver:SetTimeouts",pageLoad=9000,script=20000); go=time.time()
    try: cmd("WebDriver:Navigate",url="https://www.youtube.com/watch?v="+os.environ.get("YT","aqz-KE-bpKQ")+"&hl=en"); say("loaded",f"in {time.time()-go:.1f} s")
    except RuntimeError as e: say("loaded",f"not completely: {e}")
    time.sleep(2); say("page",js("return [location.host,document.title]"))
    b=js("const b=[...document.querySelectorAll('button,tp-yt-paper-button')].find(b=>/reject|decline|ablehnen/i.test((b.ariaLabel||'')+b.textContent));if(!b)return 'not asked';b.click();return 'declined'"); say("cookies",b)
    if b=="declined": time.sleep(4)
    say("page",js("return [location.host,document.title,(document.querySelector('.yt-playability-error-supported-renderers,.ytp-error')||{}).innerText||'no error']"))
    js("const p=document.getElementById('movie_player'),v=document.querySelector('video');v.volume=.05;p.setPlaybackQualityRange('hd2160','hd2160');if(v.paused)await v.play().catch(e=>0)")
    for i in range(20):
        if not js("return !!document.querySelector('.ad-showing')"): break
        if i==0: say("advert","waiting for it to end")
        time.sleep(2)
    try: "WINDOW" in os.environ or cmd("WebDriver:ElementClick",id=list(cmd("WebDriver:FindElement",using="css selector",value=".ytp-fullscreen-button")["value"].values())[0])
    except Exception as e: say("fullscreen",str(e))
    time.sleep(4)
    watch=lambda name,s: say(name,js("const v=document.querySelector('video'),p=document.getElementById('movie_player');const m=[];let on=1;const cb=(n,i)=>{m.push([n,i.presentedFrames]);on&&v.requestVideoFrameCallback(cb)};v.requestVideoFrameCallback(cb);const q0=v.getVideoPlaybackQuality(),a=v.currentTime,t=performance.now();await new Promise(r=>setTimeout(r,arguments[0]*1000));on=0;const q=v.getVideoPlaybackQuality();const n=p.getStatsForNerds?p.getStatsForNerds():{};return {size:[v.videoWidth,v.videoHeight],quality:p.getPlaybackQuality(),codec:n.codecs,full:!!document.fullscreenElement,advert:!!document.querySelector('.ad-showing'),played_s:+(v.currentTime-a).toFixed(1),of_s:+((performance.now()-t)/1000).toFixed(1),frames:q.totalVideoFrames-q0.totalVideoFrames,dropped:q.droppedVideoFrames-q0.droppedVideoFrames,shown:m.length?m.at(-1)[1]-m[0][1]:0,longest_gap_ms:m.length>1?Math.round(Math.max(...m.slice(1).map((x,i)=>x[0]-m[i][0]))):-1,buffered_s:n.buffer_health_seconds,error:v.error&&v.error.message}",s))
    left=int(os.environ.get("YT_SECONDS","20"))
    while left>0: watch("4K",min(10,left)); left-=10
    say("decoders",decoders()); shot("youtube")
    answers=lambda: say("answers of the video servers",chrome("return Services.prefs.getStringPref('winarny.answers','none')"))
    answers()
    say("player",js("const v=document.querySelector('video'),p=document.getElementById('movie_player');return {state:p.getPlayerState(),at:v.currentTime,ready:v.readyState,network:v.networkState,message:[...document.querySelectorAll('.ytp-error,yt-playability-error-supported-renderers,.ytp-offline-slate,tp-yt-paper-toast')].map(e=>e.innerText.trim()).filter(x=>x),automated:navigator.webdriver}"))
    if "YT_MORE" in os.environ:
        for s in map(int,os.environ.get("YT_JUMPS","120,300,60").split(",")): js("document.querySelector('video').currentTime=arguments[0];await new Promise(r=>setTimeout(r,2500))",s); watch(f"after a jump to {s} s",4); answers()
        for q in ("hd1080","hd720","hd2160"): js("document.getElementById('movie_player').setPlaybackQualityRange(arguments[0],arguments[0]);await new Promise(r=>setTimeout(r,5000))",q); watch("quality "+q,5)
        say("decoders",decoders())
def mic():
    cmd("WebDriver:Navigate",url=page)
    say("mic",js("""const s=await navigator.mediaDevices.getUserMedia({audio:{echoCancellation:false,noiseSuppression:false,autoGainControl:false}});
const c=new AudioContext();await c.resume();const n=c.createAnalyser();n.fftSize=8192;c.createMediaStreamSource(s).connect(n);await new Promise(r=>setTimeout(r,3000));
const d=new Float32Array(n.frequencyBinCount);n.getFloatFrequencyData(d);let m=0;d.forEach((x,i)=>{if(x>d[m])m=i});
const r={name:s.getAudioTracks()[0].label,context:c.state,peak_hz:Math.round(m*c.sampleRate/n.fftSize),peak_db:Math.round(d[m])};s.getTracks().forEach(t=>t.stop());return r"""))
    time.sleep(2)
part("mic",mic)
for p in parts:
    if p.startswith("file:"): part(p,lambda: video(p[5:]))
part("youtube",youtube); part("mse",mse)
part("stills",stills); part("killed",killed)
part("support",support); part("medusae",medusae); part("typing",typing); part("drawing",drawing)
part("webgl",webgl); part("bar",bar); part("v1080",lambda: video("v1080.mp4")); part("v4k",lambda: video("v4k60.mp4")); part("web",web)
try: cmd("Marionette:Quit",flags=["eForceQuit"])
except BaseException: pass
try: say("firefox ended",str(ff.wait(5)))
except subprocess.TimeoutExpired: ff.kill()
os.system(f"cat {work}/moz.log* 2>/dev/null | grep -iE \"$LOG_LINES\" | sed 's/^[^]]*\\]: //' | sort | uniq -c | sort -rn | head -$LINES_SHOWN; echo '-- firefox.log'; sort {work}/firefox.log | uniq -c | sort -rn | head -15")
print("done",flush=True)