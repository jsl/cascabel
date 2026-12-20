use cascabel_csv::{encode, Delimiter};
use db_postgres_wire::frame;

use contact_import::contacts;

fn field<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    let mut next = *at;
    let size = rattle_bytes::read_u16_be(bytes, &mut next)?;
    let data = rattle_bytes::take_bytes(bytes, &mut next, size as usize)?;
    *at = next;
    Some(data)
}

fn main() {
    let sample = "name,note\r\nZoë,\"a,b\r\n\"\"🐍\"\"\"\r\n李,=1\r\n".as_bytes();
    let rows = contacts(sample).unwrap();
    assert_eq!(rows[1][1], "a,b\r\n\"🐍\"".as_bytes());
    assert_eq!(rows[2][1], b"=1");
    assert_eq!(contacts(&encode(Delimiter::comma(), &rows)).unwrap(), rows);
    assert_eq!(contacts(b"\xef\xbb\xbfname,note\nx,\n").unwrap()[1][1], b"");
    for bad in [
        b"".as_slice(),
        b"note,name",
        b"name,name",
        b"name,note\nx",
        b"name,note\nx,y,z",
        b"name,note\nx,\xff",
        b"name,note\nx,\"open",
        b"name,note\nx,a\"b",
        b"name,note\rx,y",
    ] {
        assert!(contacts(bad).is_none());
    }
    let mut full = b"name,note\nx,".to_vec();
    full.resize(65536, b'x');
    assert!(contacts(&full).is_some());
    full.push(b'x');
    assert!(contacts(&full).is_none());

    for n in 0..65536u32 {
        let bytes = [0, (n >> 8) as u8, n as u8, 0xff, 0x80];
        for at in 0..=6 {
            let mut pos = at;
            let a = rattle_bytes::read_u16_be(&bytes, &mut pos);
            assert_eq!(a, frame::read_u16(&bytes, at));
            assert_eq!(pos, if a.is_some() { at + 2 } else { at });
            pos = at;
            let b = rattle_bytes::read_u32_be(&bytes, &mut pos);
            assert_eq!(b, frame::read_u32(&bytes, at));
            assert_eq!(pos, if b.is_some() { at + 4 } else { at });
        }
    }
    let data = b"_\x00\x03abc!";
    let mut at = 1;
    for end in 1..6 {
        assert!(field(&data[..end], &mut at).is_none());
        assert_eq!(at, 1);
    }
    assert_eq!(field(data, &mut at).unwrap(), b"abc");
    assert_eq!(at, 6);
    println!("CSV import and round trip passed, 917504 wire comparisons passed");
}
