# From the independent ZIP32 conformance audit.
import struct,zlib
from audit_oracle import build,field  # changed: module renamed
A=lambda **k:{'name':b'a.txt','data':b'hello',**k}; B=lambda **k:{'name':b'b/c.bin','data':b'\0\1\2',**k}
def smuggle(shift=0):
    """Visible: safe.txt=SAFE. ZIP64 directory hidden in a skipped extra names evil.txt=EVIL (bytes inside safe.txt's payload)."""
    ev=b'EVIL!';evil=build([{'name':b'evil.txt','data':ev}]); eo=len(evil)-22
    lo,cdh=evil[:30+8+5],bytearray(evil[30+8+5:eo]); head=30+8
    data=b'SAFE'+lo; at=head+4; cdh[42:46]=struct.pack('<I',at); cdh=bytes(cdh)
    first={'name':b'safe.txt','data':data}
    hidden=len(build([first]))-22+4   # hidden directory starts inside the skipped extra
    z=struct.pack('<IQHHIIQQQQ',0x06064b50,44,45,45,0,0,1,1,len(cdh),hidden)
    loc=struct.pack('<IIQI',0x07064b50,0,hidden+len(cdh),1)
    return build([{**first,'cx':field(0x5554,cdh+z+loc)}])
def upath(raw,new): return field(0x7075,b'\1'+struct.pack('<I',zlib.crc32(raw))+new)
Z=field(1,b'\0'*8); U=field(0x5455,b'\1\0\0\0\0')
fx={'empty':build([]),'plain':build([A(),B()]),
 'local-only extra':build([A(lx=U),B()]),'central-only extra':build([A(cx=U),B()]),'different lengths':build([A(lx=U,cx=U+field(9,b'zz')),B()]),
 'different content':build([A(lx=field(9,b'x'),cx=field(9,b'y'))]),'duplicate ids':build([A(lx=U+U,cx=U+U)]),
 'zip64 local only':build([A(lx=Z)]),'zip64 central only':build([A(cx=Z)]),'late zip64 local':build([A(lx=U+field(9)*50+Z)]),'late zip64 central, second entry':build([A(),B(cx=U+Z)]),
 'zip64 bytes inside unknown data':build([A(lx=field(9,Z))]),'zero-length unknown chain':build([A(lx=field(9)*100)]),
 'max extra 65535':build([A(lx=field(9,b'q'*65531),cx=field(9,b'q'*65531))]),'max zero-length chain':build([A(lx=field(9)*16383)]),
 '1 trailing byte':build([A(lx=U+b'\0')]),'3 trailing bytes':build([A(cx=U+b'\0\0\0')]),'declared one too long':build([A(lx=struct.pack('<HH',9,6)+b'12345')]),
 'extra overruns payload region':build([A(l_xlen=6)]),'central extra overruns eocd':build([A(c_xlen=1)]),
 'extra ends with payload magic':build([A(lx=field(9,b'PK\3\4'))]),'unicode path':build([{'name':b'safe.txt','data':b'x','lx':upath(b'safe.txt',b'../evil.txt'),'cx':upath(b'safe.txt',b'../evil.txt')}]),
 'unicode path collision':build([{'name':b'one','data':b'1','cx':upath(b'one',b'same')},{'name':b'two','data':b'2','cx':upath(b'two',b'same')}]),
 'zip64 smuggle':smuggle(),'locator only':build([A(cx=field(0x5554,struct.pack('<IIQI',0x07064b50,0,0,1)))]),
 'symlink attr':build([{'name':b'link','data':b'/etc/passwd','c_made':0x0314,'c_ea':0xA1FF<<16}]),'directory attr on file':build([A(c_ea=0x10)]),
 'case collision':build([{'name':b'A','data':b'1'},{'name':b'a','data':b'2'}]),'file and dir':build([{'name':b'a','data':b'1'},{'name':b'a/b','data':b'2'}]),'windows names':build([{'name':b'CON','data':b''},{'name':b'a.','data':b''},{'name':b'...','data':b''}]),
 'dup':build([A(),A()]),'traversal':build([{'name':b'../x','data':b''}]),'flags':build([A(l_flags=2048,c_flags=2048)]),'method':build([A(l_method=8,c_method=8)]),'crc':build([A(l_crc=1,c_crc=1)]),'local name differs':build([A(lname=b'b.txt')]),
 'gap':build([A()],gap=b'x'),'prefix':b'MZ'+build([A()]),'archive comment':build([A()],eocd={'clen':1},tail=b'c'),'sizes sentinel':build([A(l_comp=2**32-1,l_unc=2**32-1,c_comp=2**32-1,c_unc=2**32-1)]),'count 65535':build([A()],eocd={'n1':65535,'n2':65535})}
