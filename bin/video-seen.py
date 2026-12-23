# Reads small grey pictures and counts real changes; compression noise is less than one step on average.
import sys
W,H=96,54; d=sys.stdin.buffer.read(); n=len(d)//(W*H); f=[d[i*W*H:(i+1)*W*H] for i in range(n)]
seen=0; still=most=0; last=f[0]
for x in f[1:]:
    if sum(abs(a-b) for a,b in zip(x,last))>W*H*.12: seen+=1; most=max(most,still); still=0; last=x
    else: still+=1
print(f"pictures sent {n}, real changes {seen}, longest without one {max(most,still)}")