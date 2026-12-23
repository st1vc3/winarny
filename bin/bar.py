import sys
w,h=960,9; d=open(sys.argv[1],'rb').read(); n=len(d)//(w*h); last=None; broken=back=same=none=seen=0; steps={}
for i in range(n):
    f=d[i*w*h:(i+1)*w*h]; xs=[]
    for y in range(2,h-1):
        r=f[y*w:(y+1)*w]; on=[x for x in range(12,w-12) if r[x]>150] # a window has a bright border
        xs.append((on[0],on[-1]) if on and on[-1]-on[0]<20 else None)
    # The wallpaper has bright spots, but only the bar has several one above another.
    if sum(x is not None for x in xs)<3: none+=1; last=None; continue
    seen+=1
    if None in xs or max(a for a,_ in xs)-min(a for a,_ in xs)>1: broken+=1; continue
    x=xs[0][0]
    if last is not None:
        s=round((x-last)/3)
        if s<-200: s='wrap'
        elif s<0: back+=1
        steps[s]=steps.get(s,0)+1
    last=x
print(f"{n} pictures, bar in {seen}: {broken} broken, {back} went back; frames moved since the picture before: {dict(sorted(steps.items(),key=lambda k:-k[1])[:8])}")