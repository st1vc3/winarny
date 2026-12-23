# Tries to get into the connection while the desktop starts and runs, and
# listens to all that passes. As root: python3 bin/intruder.py <seconds>
import re, socket, struct, sys, threading, time, glob
end=time.time()+float(sys.argv[1]); PORT=47800
ip=[l for l in __import__("subprocess").check_output(["ip","-4","-o","addr","show","eth0"],text=True).split() if "/" in l][0].split("/")[0]
tries={}; answered=0; seen={"to the desktop":bytearray(),"to Windows":bytearray()}; lists=set()
def listen():
    s=socket.socket(socket.AF_PACKET,socket.SOCK_RAW,socket.htons(3)); s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,1<<26); s.settimeout(.3); s.bind(("eth0",0))
    while time.time()<end:
        try: p=s.recv(1<<17)
        except socket.timeout: continue
        if p[12:14]!=b"\x08\x00" or p[23]!=6: continue
        t=14+(p[14]&15)*4; a,b=struct.unpack(">HH",p[t:t+4]); d=p[t+(p[t+12]>>4)*4:14+struct.unpack(">H",p[16:18])[0]] if len(p)<65000 else p[t+(p[t+12]>>4)*4:]
        if PORT in (a,b): seen["to Windows" if a==PORT else "to the desktop"]+=d
def intrude(name,data):
    global answered
    while time.time()<end:
        try:
            c=socket.create_connection((ip,PORT),1); c.settimeout(4); c.sendall(data); r=c.recv(4096)
            tries[name+(": ANSWERED "+repr(r[:20]) if r else ": hung up on")]=tries.get(name+(": ANSWERED "+repr(r[:20]) if r else ": hung up on"),0)+1; c.close()
        except ConnectionRefusedError: pass
        except OSError as e: k=f"{name}: {type(e).__name__}"; tries[k]=tries.get(k,0)+1
        time.sleep(.2)
def peek():
    while time.time()<end:
        for f in glob.glob("/proc/[0-9]*/cmdline")+glob.glob("/proc/[0-9]*/environ"):
            try: d=open(f,"rb").read()
            except OSError: continue
            if re.search(rb"(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])",d): lists.add(f.split("/")[-1]+" of "+open(f.rsplit("/",1)[0]+"/comm").read().strip())
        time.sleep(.3)
jobs=[threading.Thread(target=listen),threading.Thread(target=peek)]+[threading.Thread(target=intrude,args=a) for a in (("old protocol",bytes([9,0,0,0,3])+bytes(8)),("silence",b""),("made-up greeting",bytes([48,0])+bytes(range(48))),("web request",b"GET / HTTP/1.1\r\n\r\n"))]
[j.start() for j in jobs]; [j.join() for j in jobs]
print("attempts:",tries); print("64-digit keys in program lists or environments:",lists or "none")
for way,d in seen.items():
    n=len(d); c=[0]*256
    for b in d[-2_000_000:]: c[b]+=1
    m=sum(c); import math; e=-sum(x/m*math.log2(x/m) for x in c if x) if m else 0
    print(f"{way}: {n} bytes heard, {len(re.findall(bytes([0,0,1]),bytes(d)))} video start codes ({n/2**24:.1f} expected by chance), {e:.4f} of 8 bits random")