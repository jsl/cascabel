def gmul(a,b):
    p=0
    for _ in range(8):
        if b&1: p^=a
        hi=a&0x80; a=(a<<1)&0xff
        if hi: a^=0x1b
        b>>=1
    return p
inv=[0]*256
for x in range(1,256):
    for y in range(1,256):
        if gmul(x,y)==1: inv[x]=y;break
def rot(b,n): return ((b<<n)|(b>>(8-n)))&0xff
s=[0]*256
for x in range(256):
    b=inv[x]; s[x]=b^rot(b,1)^rot(b,2)^rot(b,3)^rot(b,4)^0x63
si=[0]*256
for i,v in enumerate(s): si[v]=i
assert s[0]==0x63 and s[0x53]==0xed and si[0x63]==0
def fmt(name,t,doc):
    out=[doc,f"const {name}: [u8; 256] = ["]
    for r in range(0,256,16):
        out.append("    "+", ".join(str(v) for v in t[r:r+16])+",")
    out.append("];")
    return "\n".join(out)
print(fmt("SBOX",s,"/// FIPS-197 §5.1.1 Figure 7: the S-box, indexed by the input byte."))
print()
print(fmt("INV_SBOX",si,"/// FIPS-197 §5.3.2 Figure 14: the inverse S-box."))
