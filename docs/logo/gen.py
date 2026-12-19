import math,sys
cx=cy=256
def pt(r,t): a=math.radians(t); return cx+r*math.cos(a), cy+r*math.sin(a)
# body: tapering arc, head at theta=-48 (upper right), sweeping over top, left, bottom to theta=-312
N=120; outer=[];inner=[]
t0,t1=-52,-296
for i in range(N+1):
    u=i/N; t=t0+(t1-t0)*u
    w=62-30*u**1.3            # full width
    outer.append(pt(168+w/2,t)); inner.append(pt(168-w/2,t))
d="M"+" L".join(f"{x:.1f},{y:.1f}" for x,y in outer)+" L"+" L".join(f"{x:.1f},{y:.1f}" for x,y in reversed(inner))+" Z"
hx,hy=pt(168,t0)
# rattle: spiral inward from the tail
segs=[];n=8
t=t1; r=168
out=[];P=[]
for i in range(n):
    u=i/(n-1)
    half=37-19*u               # radial half-length
    wid=half*0.56
    # advance along path by ~wid*1.55
    step=math.degrees((wid*1.5)/r)
    t-=step if i else step*0.35
    r-=9.5 if i else 0
    x,y=pt(r,t)
    col=tuple(round(a+(b-a)*u) for a,b in zip((0xF4,0xB0,0x3F),(0xD6,0x56,0x2B)))
    P.append((x,y,t,half))
    out.append(f'<ellipse cx="{x:.1f}" cy="{y:.1f}" rx="{half:.1f}" ry="{wid:.1f}" transform="rotate({t:.1f} {x:.1f} {y:.1f})" fill="#{col[0]:02X}{col[1]:02X}{col[2]:02X}" stroke="#fff" stroke-width="3.5"/>')
arcs=[]
for k,(x,y,t,half) in enumerate(P):
    if k in (3,5):
        for sgn in (1,-1):
            for j,o in enumerate((13,25)):
                X=sgn*(half+o); h=15-4*j
                arcs.append(f'<path d="M{X:.1f},{-h} Q{X+sgn*7:.1f},0 {X:.1f},{h}" transform="translate({x:.1f} {y:.1f}) rotate({t:.1f})" fill="none" stroke="#D6562B" stroke-width="5" stroke-linecap="round" opacity="{0.9-0.35*j}"/>')
svg=f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" role="img" aria-label="Cascabel logo: a rattlesnake curled into the letter C, striking, its rattle shaking at the tail">
<path d="{d}" fill="#14274E"/>
<g transform="translate({hx:.1f} {hy:.1f}) rotate({t0+90})">
<path d="M70,0 L92,0 M90,0 L104,-9 M90,0 L104,9" stroke="#D6562B" stroke-width="5" stroke-linecap="round" fill="none"/>
<path d="M-16,-31 Q34,-50 72,-5 Q76,0 72,5 Q34,50 -16,31 Z" fill="#14274E"/>
<circle cx="34" cy="-15" r="6.5" fill="#F4B03F"/>
</g>
{chr(10).join(arcs)}
{chr(10).join(reversed(out))}
</svg>'''
open('snake2.svg','w').write(svg)
