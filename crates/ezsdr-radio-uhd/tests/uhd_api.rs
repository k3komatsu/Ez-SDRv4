//! UR-3 against libuhd itself, with no device attached (feature `uhd`).
#![cfg(feature = "uhd")]

static UHD_API_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn uhd_api_find_returns() {
    let _test = UHD_API_TEST_LOCK.lock().unwrap();
    // An empty list on a machine with no USRP; the call itself must not fail.
    let found = ezsdr_radio_uhd::uhd_find("").unwrap();
    println!("uhd_usrp_find: {found:?}");
}

#[test]
fn uhd_api_open_of_an_absent_device_is_an_error_with_uhd_s_text() {
    let _test = UHD_API_TEST_LOCK.lock().unwrap();
    // 192.0.2.1 is TEST-NET-1 (RFC 5737): nothing answers there.
    let error = ezsdr_radio_uhd::open("addr=192.0.2.1").err().expect("no device answers").message;
    assert!(error.starts_with("uhd_usrp_make: UHD error "), "{error}");
    let text = error.split_once(": ").and_then(|(_, rest)| rest.split_once(": ")).map_or("", |(_, text)| text);
    assert!(!text.trim().is_empty(), "UHD's own text: {error}");
}

#[test]
fn uhd_api_struct_sizes_match_the_headers() {
    let _test = UHD_API_TEST_LOCK.lock().unwrap();
    // Measured with `cc` against UHD 4.10.0's headers on arm64 macOS (LP64); x86_64
    // Linux lays the six out alike (`uhd/usrp/usrp.h`, `uhd/types/ranges.h`,
    // `uhd/types/usrp_info.h`).
    assert_eq!(
        ezsdr_radio_uhd::uhd_struct_sizes(),
        [("uhd_stream_args_t", 40), ("uhd_stream_cmd_t", 40), ("uhd_tune_request_t", 48), ("uhd_tune_result_t", 40), ("uhd_range_t", 24), ("uhd_usrp_rx_info_t", 64),]
    );
}

#[test]
fn uhd_api_a_streamer_is_freed_once() {
    let _test = UHD_API_TEST_LOCK.lock().unwrap();
    // `rx_open`'s and `tx_open`'s own path, without a device: each handle's make/free runs,
    // and UHD's own free stores NULL in the slot it is given (`usrp_c.cpp:97-101`), so the
    // freed state is what a second free through that slot would find (a copy of a handle
    // freed twice still aborts).
    for _ in 0..3 {
        ezsdr_radio_uhd::uhd_streamer_lifecycle().unwrap();
    }
}

#[test]
fn uhd_api_a_refused_subdev_spec_is_freed_once() {
    let _test = UHD_API_TEST_LOCK.lock().unwrap();
    // `set_subdev_spec`'s own path, without a device (UR-3), against real libuhd: a three-part
    // token is refused with `uhd_subdev_spec_make`'s error and UHD's own text, and an accepted
    // markup's path (make, then free) runs. The frees themselves leave no witness here —
    // `uhd_subdev_spec_free` stores NULL, so a second free through the same slot deletes
    // nothing (`subdev_spec_c.cpp:41`) —; the count each path frees is pinned by the replaced
    // calls of `src/uhd.rs`'s `uhd_a_subdev_spec_is_freed_once_on_every_path` (feature `uhd`).
    for _ in 0..3 {
        let error = ezsdr_radio_uhd::uhd_subdev_spec_lifecycle("A:0:1").expect_err("a three-part token is refused");
        assert!(error.message.starts_with("uhd_subdev_spec_make: UHD error "), "{}", error.message);
        assert!(error.message.contains("invalid subdev-spec markup string"), "{}", error.message);
        ezsdr_radio_uhd::uhd_subdev_spec_lifecycle("A:0 B:1").unwrap();
    }
}

// ------------------------------------------------- the two PPS declarations (UR-3)

/// The first occurrence of `name` as a whole word in `text`.
fn find_name(text: &str, name: &str) -> Option<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(at) = text[from..].find(name).map(|i| from + i) {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return Some(at);
        }
        from = at + name.len();
    }
    None
}

/// `text` with each `/* ... */` and `// ...` comment replaced by one space.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i..].starts_with("/*") {
            i = text[i + 2..].find("*/").map_or(text.len(), |end| i + 2 + end + 2);
            out.push(' ');
        } else if text[i..].starts_with("//") {
            i = text[i..].find('\n').map_or(text.len(), |end| i + end);
            out.push(' ');
        } else {
            let c = text[i..].chars().next().expect("a char boundary");
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// The words of `text`, one space apart.
fn said(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The C type as the Rust one the extern block spells (`uhd_error`, `uhd_usrp_handle` and
/// `*mut` as written), or an error naming a type the normaliser does not know: a header
/// this check cannot read must fail it, never be passed over.
fn canonical_c_type(text: &str) -> Result<String, String> {
    let squeezed = text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    match squeezed.as_str() {
        "uhd_error" => Ok("uhd_error".to_owned()),
        "size_t" => Ok("usize".to_owned()),
        "int64_t" => Ok("i64".to_owned()),
        "double" => Ok("f64".to_owned()),
        "uhd_usrp_handle" => Ok("uhd_usrp_handle".to_owned()),
        "int64_t*" => Ok("*mut i64".to_owned()),
        "double*" => Ok("*mut f64".to_owned()),
        other => Err(format!("urate: the normaliser does not recognise the C type `{other}`")),
    }
}

/// The Rust type as written (`*mut`/`*const` kept), or an error naming a type it does not know.
fn canonical_rust_type(text: &str) -> Result<String, String> {
    let ty = said(text);
    for pointer in ["*mut", "*const"] {
        if let Some(pointee) = ty.strip_prefix(&format!("{pointer} ")) {
            return match pointee {
                "i64" | "f64" | "usize" | "u8" | "c_char" | "c_void" => Ok(ty),
                other => Err(format!("urate: the normaliser does not recognise the Rust pointee `{other}`")),
            };
        }
    }
    match ty.as_str() {
        "uhd_error" | "uhd_usrp_handle" | "usize" | "u64" | "u32" | "i64" | "i32" | "f64" | "f32" | "bool" | "c_int" | "c_char" | "c_void" => Ok(ty),
        other => Err(format!("urate: the normaliser does not recognise the Rust type `{other}`")),
    }
}

/// The return type and argument types `header` declares `name` with.
fn header_signature(header: &str, name: &str) -> Result<(String, Vec<String>), String> {
    let at = find_name(header, name).ok_or_else(|| format!("urate: `{name}` is not declared in the installed header"))?;
    let before = &header[..at];
    let start = before.rfind("UHD_API").unwrap_or_else(|| before.rfind('\n').map_or(0, |i| i + 1));
    let end = at + header[at..].find(';').ok_or_else(|| format!("urate: `{name}`'s header declaration has no `;`"))?;
    let declaration = said(&strip_comments(&header[start..end]));
    let declaration = declaration.strip_prefix("UHD_API ").unwrap_or(&declaration);
    let (head, rest) = declaration.split_once('(').ok_or_else(|| format!("urate: `{name}`'s header declaration has no `(`: {declaration}"))?;
    let args = rest.rsplit_once(')').ok_or_else(|| format!("urate: `{name}`'s header declaration has no `)`: {declaration}"))?.0;
    let mut tokens = head.split_whitespace().collect::<Vec<_>>();
    if tokens.pop() != Some(name) {
        return Err(format!("urate: `{name}`'s first whole-word mention is not its declaration: {declaration}"));
    }
    let returns = canonical_c_type(&tokens.join(" ")).map_err(|e| format!("{e} (in `{name}`'s return type)"))?;
    let mut types = Vec::new();
    if !args.trim().is_empty() && args.trim() != "void" {
        for argument in args.split(',') {
            let mut tokens = argument.split_whitespace().collect::<Vec<_>>();
            // UHD names every parameter: the last word is its name, not its type.
            if tokens.len() > 1 {
                tokens.pop();
            }
            types.push(canonical_c_type(&tokens.join(" ")).map_err(|e| format!("{e} (in `{name}`'s argument `{}`)", argument.trim()))?);
        }
    }
    Ok((returns, types))
}

/// The return type and argument types `src/uhd.rs` declares `name` with.
fn rust_signature(source: &str, name: &str) -> Result<(String, Vec<String>), String> {
    let at = find_name(source, name).ok_or_else(|| format!("urate: `{name}` is not declared in `src/uhd.rs`"))?;
    let start = source[..at].rfind("fn ").ok_or_else(|| format!("urate: `{name}` has no `fn` before it in `src/uhd.rs`"))?;
    let end = at + source[at..].find(';').ok_or_else(|| format!("urate: `{name}`'s declaration in `src/uhd.rs` has no `;`"))?;
    let declaration = said(&strip_comments(&source[start..end]));
    let declaration = declaration.strip_prefix("fn ").unwrap_or(&declaration);
    let (head, rest) = declaration.split_once('(').ok_or_else(|| format!("urate: `{name}`'s Rust declaration has no `(`: {declaration}"))?;
    if head.trim() != name {
        return Err(format!("urate: the `fn` found for `{name}` names `{}`", head.trim()));
    }
    let (args, tail) = rest.rsplit_once(')').ok_or_else(|| format!("urate: `{name}`'s Rust declaration has no `)`: {declaration}"))?;
    let returns = tail.trim().strip_prefix("->").ok_or_else(|| format!("urate: `{name}`'s Rust declaration has no `->`: {declaration}"))?.trim();
    let mut types = Vec::new();
    if !args.trim().is_empty() {
        for argument in args.split(',') {
            let (_, ty) = argument.split_once(':').ok_or_else(|| format!("urate: `{name}`'s argument `{}` has no type", argument.trim()))?;
            types.push(canonical_rust_type(ty).map_err(|e| format!("{e} (in `{name}`)"))?);
        }
    }
    Ok((canonical_rust_type(returns).map_err(|e| format!("{e} (in `{name}`'s return type)"))?, types))
}

/// Compares the header's declaration of `name` with the Rust one, naming what differs.
fn same_declaration(header: &str, source: &str, name: &str) -> Result<(), String> {
    let (c_returns, c_args) = header_signature(header, name)?;
    let (r_returns, r_args) = rust_signature(source, name)?;
    if c_returns != r_returns {
        return Err(format!("urate: `{name}` returns `{c_returns}` in the header and `{r_returns}` in `src/uhd.rs`"));
    }
    if c_args.len() != r_args.len() {
        return Err(format!("urate: `{name}` takes {} argument(s) in the header ({c_args:?}) and {} in `src/uhd.rs` ({r_args:?})", c_args.len(), r_args.len()));
    }
    for (i, (c, r)) in c_args.iter().zip(&r_args).enumerate() {
        if c != r {
            return Err(format!("urate: `{name}`'s argument {i} is `{c}` in the header and `{r}` in `src/uhd.rs`"));
        }
    }
    Ok(())
}

/// Both PPS declarations of UR-3, each against its C prototype.
fn pps_declarations_match(header: &str, source: &str) -> Result<(), String> {
    for name in ["uhd_usrp_get_time_last_pps", "uhd_usrp_set_time_next_pps", "uhd_usrp_set_time_now"] {
        same_declaration(header, source, name)?;
    }
    Ok(())
}

#[test]
fn ur_03_the_declared_pps_functions_match_the_installed_header() {
    let _test = UHD_API_TEST_LOCK.lock().unwrap();
    // The include directory of the UHD this build links; no readable header is a failure, not a skip.
    let include = match std::env::var("UHD_INCLUDE_DIR") {
        Ok(dir) => dir,
        Err(_) => {
            let out = std::process::Command::new("pkg-config").args(["--variable=includedir", "uhd"]).output().expect("pkg-config runs");
            assert!(out.status.success(), "pkg-config --variable=includedir uhd: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).expect("pkg-config's output is UTF-8").trim().to_owned()
        }
    };
    let path = std::path::Path::new(&include).join("uhd/usrp/usrp.h");
    let header = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read the installed UHD header {}: {e}", path.display()));
    pps_declarations_match(&header, include_str!("../src/uhd.rs")).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn ur_03_the_header_check_rejects_a_moved_mboard_and_a_u32() {
    // The pure comparison on literal copies of the two declarations, so that it runs without
    // an installed header: a moved `mboard`, a `u32` mboard and another return type each fail.
    let header = concat!(
        "UHD_API uhd_error uhd_usrp_set_time_now(\n",
        "    uhd_usrp_handle h, int64_t full_secs, double frac_secs, size_t mboard);\n",
        "UHD_API uhd_error uhd_usrp_get_time_last_pps(\n",
        "    uhd_usrp_handle h, size_t mboard, int64_t* full_secs_out, double* frac_secs_out);\n",
        "//! Set the time\n",
        "UHD_API uhd_error uhd_usrp_set_time_next_pps(\n",
        "    uhd_usrp_handle h, int64_t full_secs, double frac_secs, size_t mboard);\n",
    );
    let source = concat!(
        "pub fn uhd_usrp_set_time_now(h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error;\n",
        "pub fn uhd_usrp_get_time_last_pps(h: uhd_usrp_handle, mboard: usize, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> uhd_error;\n",
        "pub fn uhd_usrp_set_time_next_pps(h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error;\n",
    );
    pps_declarations_match(header, source).expect("the correct pair");
    let moved = header.replace("uhd_usrp_handle h, int64_t full_secs, double frac_secs, size_t mboard", "uhd_usrp_handle h, size_t mboard, int64_t full_secs, double frac_secs");
    let error = pps_declarations_match(&moved, source).unwrap_err();
    assert!(error.contains("uhd_usrp_set_time_next_pps") && error.contains("argument 1"), "{error}");
    let u32 = source.replace("frac_secs: f64, mboard: usize", "frac_secs: f64, mboard: u32");
    let error = pps_declarations_match(header, &u32).unwrap_err();
    assert!(error.contains("uhd_usrp_set_time_next_pps") && error.contains("`usize`") && error.contains("`u32`"), "{error}");
    let wrong_return = source.replace("frac_secs: f64, mboard: usize) -> uhd_error", "frac_secs: f64, mboard: usize) -> u32");
    let error = pps_declarations_match(header, &wrong_return).unwrap_err();
    assert!(error.contains("uhd_usrp_set_time_next_pps") && error.contains("returns"), "{error}");
}
