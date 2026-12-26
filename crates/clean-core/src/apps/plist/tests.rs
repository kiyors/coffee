use super::*;

#[test]
fn parses_xml_plist_with_entities_comments_and_nested_containers() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <!-- comment -->
  <key>CFBundleIdentifier</key>
  <string>com.example.Demo</string>
  <key>CFBundleDisplayName</key>
  <string>Demo &amp; Co &#x2615;</string>
  <key>ProgramArguments</key>
  <array>
<string>/Applications/Demo.app/Contents/MacOS/Demo</string>
<string>--background</string>
  </array>
  <key>KeepAlive</key>
  <true/>
  <key>Empty</key>
  <string/>
</dict>
</plist>"#;

    let val = parse_plist_bytes(xml.as_bytes()).expect("parse xml");
    assert_eq!(val.get_str("CFBundleIdentifier"), Some("com.example.Demo"));
    assert_eq!(val.get_str("CFBundleDisplayName"), Some("Demo & Co ☕"));
    assert_eq!(
        val.get_string_array("ProgramArguments"),
        Some(vec![
            "/Applications/Demo.app/Contents/MacOS/Demo",
            "--background"
        ])
    );
    assert_eq!(
        val.as_dict().unwrap().get("KeepAlive"),
        Some(&PlistValue::Bool(true))
    );
    assert_eq!(val.get_str("Empty"), Some(""));
}

#[test]
fn parses_minimal_bplist00_dict() {
    // Construct a valid bplist00 for {"Label": "com.example.agent"}.
    let mut buf = Vec::new();
    buf.extend_from_slice(b"bplist00");
    let off_dict = buf.len();
    buf.push(0xD1); // dict with 1 entry
    buf.push(1); // key ref
    buf.push(2); // val ref
    let off_key = buf.len();
    buf.push(0x55); // ASCII len 5
    buf.extend_from_slice(b"Label");
    let off_val = buf.len();
    buf.push(0x5F); // extended ASCII len
    buf.push(0x10); // 1-byte int
    buf.push(17);
    buf.extend_from_slice(b"com.example.agent");
    let table_off = buf.len();
    buf.push(off_dict as u8);
    buf.push(off_key as u8);
    buf.push(off_val as u8);
    let mut trailer = [0u8; 32];
    trailer[6] = 1; // offset_int_size
    trailer[7] = 1; // object_ref_size
    trailer[8..16].copy_from_slice(&3u64.to_be_bytes());
    trailer[16..24].copy_from_slice(&0u64.to_be_bytes());
    trailer[24..32].copy_from_slice(&(table_off as u64).to_be_bytes());
    buf.extend_from_slice(&trailer);

    let val = parse_plist_bytes(&buf).expect("parse bplist");
    assert_eq!(val.get_str("Label"), Some("com.example.agent"));
}

#[test]
fn parses_old_style_and_utf16_strings_files() {
    let old = r#"/* Header */
"CFBundleDisplayName" = "Café App"; // inline comment
CFBundleName = "Cafe";
"#;
    let map = parse_strings_bytes(old.as_bytes()).expect("parse strings");
    assert_eq!(
        map.get("CFBundleDisplayName").map(String::as_str),
        Some("Café App")
    );
    assert_eq!(map.get("CFBundleName").map(String::as_str), Some("Cafe"));

    let mut utf16 = vec![0xFF, 0xFE];
    for unit in "\"CFBundleDisplayName\" = \"Hello\";\n".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let map16 = parse_strings_bytes(&utf16).expect("parse utf16 strings");
    assert_eq!(
        map16.get("CFBundleDisplayName").map(String::as_str),
        Some("Hello")
    );
}

#[test]
fn rejects_malformed_or_truncated_plist() {
    assert!(parse_plist_bytes(b"not a plist").is_err());
    assert!(parse_plist_bytes(b"bplist00short").is_err());
    assert!(parse_plist_bytes(b"<plist><dict><key>a</key></plist>").is_err());
    assert!(parse_plist_bytes(b"<plist><string>a &unknown; b</string></plist>").is_err());
    assert!(parse_plist_bytes(b"<plist><string>ok</string></plist>garbage").is_err());
}

#[test]
fn parses_mid_text_cdata_and_utf16_surrogates() {
    let xml = b"<plist><dict><key>k</key><string>pre <![CDATA[a&b</string>]]> post</string></dict></plist>";
    let val = parse_plist_bytes(xml).expect("mid-text cdata");
    assert_eq!(val.get_str("k"), Some("pre a&b</string> post"));

    let strings = r#""emoji" = "\UD83D\UDE00"; "oct" = "\101";"#;
    let map = parse_strings_bytes(strings.as_bytes()).expect("parse escapes");
    assert_eq!(map.get("emoji").map(String::as_str), Some("😀"));
    assert_eq!(map.get("oct").map(String::as_str), Some("A"));
}

#[test]
fn rejects_bplist_exponential_dag_blowup() {
    // Construct a 32-level DAG where each array aliases the child twice (2^32 visits).
    let mut body = Vec::new();
    let mut offsets = Vec::new();
    // Object 0: leaf boolean `true`.
    offsets.push(8 + body.len());
    body.push(0x09);
    // Objects 1..=32: array [prev, prev].
    for i in 1u8..=32 {
        offsets.push(8 + body.len());
        body.push(0xA2);
        body.push(i - 1);
        body.push(i - 1);
    }
    let mut data = b"bplist00".to_vec();
    data.extend_from_slice(&body);
    let offset_table_offset = data.len() as u64;
    for off in &offsets {
        data.extend_from_slice(&(*off as u16).to_be_bytes());
    }
    let mut trailer = [0u8; 32];
    trailer[6] = 2; // offset_int_size
    trailer[7] = 1; // object_ref_size
    trailer[8..16].copy_from_slice(&(offsets.len() as u64).to_be_bytes());
    trailer[16..24].copy_from_slice(&32u64.to_be_bytes()); // top_object
    trailer[24..32].copy_from_slice(&offset_table_offset.to_be_bytes());
    data.extend_from_slice(&trailer);

    let err = parse_plist_bytes(&data).expect_err("must reject exponential DAG");
    assert!(err.contains("budget"), "unexpected error: {err}");
}

#[test]
fn parses_multibyte_utf8_at_start_and_inside_text_nodes() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>NSHumanReadableCopyright</key>
  <string>© 2026 Example Corp</string>
  <key>EmojiStart</key>
  <string>☕ Coffee &amp; 🚀 Launch</string>
  <key>😀Key</key>
  <string>©©©<![CDATA[a&b©]]>😀</string>
</dict>
</plist>"#;

    let val = parse_plist_bytes(xml.as_bytes()).expect("parse multibyte utf-8 plist");
    assert_eq!(
        val.get_str("NSHumanReadableCopyright"),
        Some("© 2026 Example Corp")
    );
    assert_eq!(val.get_str("EmojiStart"), Some("☕ Coffee & 🚀 Launch"));
    assert_eq!(val.get_str("😀Key"), Some("©©©a&b©😀"));
}

#[test]
fn binary_payload_aliases_consume_the_expanded_byte_budget() {
    // A modest array of references can dwarf its file even when its object
    // count is far below the expansion limit.
    let mut data = b"bplist00".to_vec();
    data.extend([0xaf, 0x11, 0x04, 0x00]);
    data.extend([1; 1024]);
    let payload = data.len() as u16;
    data.extend([0x4f, 0x11, 0x80, 0x00]);
    data.resize(data.len() + 32768, 0);
    let table = data.len() as u64;
    data.extend(8u16.to_be_bytes());
    data.extend(payload.to_be_bytes());
    let mut trailer = [0u8; 32];
    trailer[6] = 2;
    trailer[7] = 1;
    trailer[15] = 2;
    trailer[24..].copy_from_slice(&table.to_be_bytes());
    data.extend(trailer);
    assert!(parse_plist_bytes(&data)
        .unwrap_err()
        .contains("byte budget"));
}
