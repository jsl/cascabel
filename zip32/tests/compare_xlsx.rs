//! Compares `shed_zip32::writer::ZipWriter` byte-for-byte against `cascabel_xlsx::zip::Zip`
//! on identical valid unique-name entries, and demonstrates behavioral differences.

use cascabel_xlsx::zip::Zip as XlsxZip;
use shed_zip32::error::Error as Zip32Error;
use shed_zip32::reader::parse_archive;
use shed_zip32::writer::ZipWriter;

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn compare_case(c: &mut Checks, label: &str, entries: &[(&[u8], &[u8])]) {
    let mut z32 = ZipWriter::new();
    let mut xz = XlsxZip::new();
    let mut i: usize = 0;
    while i < entries.len() {
        let name = entries[i].0;
        let data = entries[i].1;
        c.check(z32.add(name, data).is_ok(), &format!("{}: shed_zip32 add ok", label));
        c.check(xz.add(name, data).is_ok(), &format!("{}: xlsx::zip add ok", label));
        i += 1;
    }
    let b32 = z32.finish();
    let bx = match xz.finish() {
        Ok(b) => b,
        Err(_) => {
            c.check(false, &format!("{}: xlsx::zip finish ok", label));
            return;
        }
    };
    let eq = b32 == bx;
    c.check(eq, &format!("{}: byte-for-byte equal (len {} vs {})", label, b32.len(), bx.len()));
    if eq {
        println!("MATCH {}: {} bytes identical", label, b32.len());
    } else {
        println!("DIFF  {}: shed_zip32={} bytes, xlsx::zip={} bytes", label, b32.len(), bx.len());
    }
    // Reader round-trip (available in shed_zip32, writer-only in xlsx::zip)
    match parse_archive(&bx) {
        Ok(parsed) => {
            c.check(parsed.len() == entries.len(), &format!("{}: shed_zip32 parses xlsx::zip output", label));
        }
        Err(e) => {
            c.check(false, &format!("{}: shed_zip32 failed to parse xlsx::zip output: {}", label, e.code()));
        }
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // 1. Empty archive
    let empty: [(&[u8], &[u8]); 0] = [];
    compare_case(&mut c, "empty", &empty);

    // 2. Single empty entry
    let single_empty: [(&[u8], &[u8]); 1] = [(b"empty.txt", b"")];
    compare_case(&mut c, "single_empty", &single_empty);

    // 3. Multi-entry mixed payloads
    let multi: [(&[u8], &[u8]); 3] = [
        (b"a.txt", b"alpha payload"),
        (b"dir/b.bin", b"\x00\x01\x02\xfe\xff"),
        (b"c/d/e.xml", b"<root/>"),
    ];
    compare_case(&mut c, "multi_entry", &multi);

    // 4. XLSX-shaped entry set (all 6 standard SpreadsheetML part names)
    let xlsx_parts: [(&[u8], &[u8]); 6] = [
        (b"[Content_Types].xml", b"<Types/>"),
        (b"_rels/.rels", b"<Relationships/>"),
        (b"xl/workbook.xml", b"<workbook/>"),
        (b"xl/_rels/workbook.xml.rels", b"<Relationships/>"),
        (b"xl/styles.xml", b"<styleSheet/>"),
        (b"xl/worksheets/sheet1.xml", b"<worksheet/>"),
    ];
    compare_case(&mut c, "xlsx_shaped", &xlsx_parts);

    // 5. Behavioral difference: duplicate entry name
    let mut z32 = ZipWriter::new();
    let mut xz = XlsxZip::new();
    c.check(z32.add(b"dup.txt", b"first").is_ok(), "dup: shed_zip32 first ok");
    let z32_dup = z32.add(b"dup.txt", b"second");
    c.check(z32_dup == Err(Zip32Error::DuplicateEntryName), "dup: shed_zip32 refuses duplicate");
    c.check(xz.add(b"dup.txt", b"first").is_ok(), "dup: xlsx::zip first ok");
    let xz_dup = xz.add(b"dup.txt", b"second");
    c.check(xz_dup.is_ok(), "dup: xlsx::zip accepts duplicate (known difference)");
    let z32_bytes = z32.finish();
    let xz_bytes = match xz.finish() {
        Ok(b) => b,
        Err(_) => Vec::new(),
    };
    c.check(parse_archive(&z32_bytes).is_ok(), "dup: shed_zip32 output parses cleanly");
    let xz_dup_refused = match parse_archive(&xz_bytes) {
        Err(e) => e == Zip32Error::DuplicateEntryName,
        Ok(_) => false,
    };
    c.check(xz_dup_refused, "dup: shed_zip32 reader rejects xlsx::zip duplicate archive");
    println!(
        "DIFF  duplicate_entry_name: shed_zip32=Err(zip32.duplicate_entry_name), xlsx::zip=Ok(count=2), shed_zip32::parse_archive(xlsx_out)=Err(zip32.duplicate_entry_name)"
    );

    println!("compare_xlsx: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
