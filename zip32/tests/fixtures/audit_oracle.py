# From the independent ZIP32 conformance audit.
"""Independent ZIP32 STORE oracle and fixture builder. Shares no code with the candidates."""
import struct,zlib
def field(i,d=b''): return struct.pack('<HH',i,len(d))+d
def build(es,eocd=None,gap=b'',tail=b''):
    """es: dicts with name,data and optional lx,cx (extras) and overrides l_/c_ + field."""
    out=b'';cd=b''
    for e in es:
        n,d=e['name'],e['data'];lx,cx=e.get('lx',b''),e.get('cx',b'')
        v=dict(ver=20,flags=0,method=0,time=0,date=33,crc=zlib.crc32(d),comp=len(d),unc=len(d),nlen=len(n))
        L={**v,'xlen':len(lx),**{k[2:]:x for k,x in e.items() if k[:2]=='l_'}}
        C={**v,'xlen':len(cx),'made':20,'clen':0,'disk':0,'ia':0,'ea':0,'off':len(out),**{k[2:]:x for k,x in e.items() if k[:2]=='c_'}}
        out+=struct.pack('<IHHHHHIIIHH',0x04034b50,L['ver'],L['flags'],L['method'],L['time'],L['date'],L['crc'],L['comp'],L['unc'],L['nlen'],L['xlen'])+e.get('lname',n)+lx+d
        cd+=struct.pack('<IHHHHHHIIIHHHHHII',0x02014b50,C['made'],C['ver'],C['flags'],C['method'],C['time'],C['date'],C['crc'],C['comp'],C['unc'],C['nlen'],C['xlen'],C['clen'],C['disk'],C['ia'],C['ea'],C['off'])+n+cx+e.get('comment',b'')
    E=dict(disk=0,cdd=0,n1=len(es),n2=len(es),size=len(cd),off=len(out+gap),clen=0);E.update(eocd or {})
    return out+gap+cd+struct.pack('<IHHHHIIH',0x06054b50,E['disk'],E['cdd'],E['n1'],E['n2'],E['size'],E['off'],E['clen'])+tail
class Bad(Exception): pass
def name_ok(n):
    return 0<len(n)<65536 and all(33<=b<=126 and b not in b'\\:' for b in n) and all(s not in(b'',b'.',b'..') for s in n.split(b'/'))
def chain(x):
    while x:
        if len(x)<4: raise Bad('unsupported_profile')
        i,l=struct.unpack_from('<HH',x)
        if len(x)-4<l or i==1: raise Bad('unsupported_profile')
        x=x[4+l:]
def parse(b,extras=True):
    """extras=False is the t91 profile. Order of refusals follows the published spec."""
    def need(c,e):
        if not c: raise Bad(e)
    need(len(b)>=22,'truncated'); p=len(b)-22
    sig,d1,d2,n1,n2,size,off,cl=struct.unpack_from('<IHHHHIIH',b,p)
    need(sig==0x06054b50,'bad_signature'); need(d1==d2==0 and n1==n2<65535 and size!=0xffffffff!=off and cl==0,'unsupported_profile'); need(off+size==p,'bad_offset')
    c=off;l=0;seen=set();out=[]
    for _ in range(n1):
        need(p-c>=46,'truncated')
        s,mk,v,f,m,t,dt,crc,cs,us,nl,xl,cml,dk,ia,ea,lo=struct.unpack_from('<IHHHHHHIIIHHHHHII',b,c)
        need(s==0x02014b50,'bad_signature'); need(v<=20 and f==m==cml==dk==0 and(extras or xl==0),'unsupported_profile'); need(cs==us,'size_mismatch'); need(cs!=0xffffffff!=lo,'unsupported_profile'); need(nl,'bad_entry_name'); need(p-c-46>=nl+xl,'truncated')
        n=b[c+46:c+46+nl]; need(name_ok(n),'bad_entry_name'); need(n not in seen,'duplicate_entry_name'); need(lo==l,'bad_offset'); need(off-l>=30,'truncated')
        s,v2,f,m,t2,dt2,crc2,cs2,us2,nl2,lx=struct.unpack_from('<IHHHHHIIIHH',b,l)
        need(s==0x04034b50,'bad_signature'); need(v2<=20 and f==m==0 and(extras or lx==0),'unsupported_profile'); need(cs2==us2,'size_mismatch'); need(cs2!=0xffffffff,'unsupported_profile'); need(nl2,'bad_entry_name')
        need((v2,t2,dt2,crc2,cs2,nl2)==(v,t,dt,crc,cs,nl),'header_mismatch'); need(off-l-30>=nl+lx+cs,'truncated'); need(b[l+30:l+30+nl]==n,'header_mismatch')
        chain(b[l+30+nl:l+30+nl+lx]); chain(b[c+46+nl:c+46+nl+xl])
        d=b[l+30+nl+lx:l+30+nl+lx+cs]; need(zlib.crc32(d)==crc,'crc_mismatch')
        out.append((n,d,crc,l,lx)); seen.add(n); c+=46+nl+xl; l+=30+nl+lx+cs
    need(c==p and l==off,'trailing_bytes'); return out
def verdict(b,extras=True):
    try: r=parse(b,extras)
    except Bad as e: return 'ERR zip32.'+str(e)
    return 'OK '+' '.join(f'{n.hex()}:{d.hex()}:{c}:{o}:{x}' for n,d,c,o,x in r)
