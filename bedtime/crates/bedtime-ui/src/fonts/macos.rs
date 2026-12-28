//! macOS CoreText system fallback lookup for characters missing from the
//! loaded fonts.
//!
//! Uses `CTFontCreateForString` so scripts like CJK, Arabic, Hebrew and
//! Devanagari get macOS's locale-aware cascade choice (e.g. PingFang / Hiragino
//! / Apple Symbols) without preloading every system font.
use std::{
    ffi::{CStr, c_char, c_void},
    path::PathBuf,
    ptr,
};

type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFURLRef = *const c_void;
type CTFontRef = *const c_void;
type CFTypeRef = *const c_void;
type CFIndex = isize;
type Boolean = u8;

#[repr(C)]
struct CFRange {
    location: CFIndex,
    length: CFIndex,
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithCharacters(
        alloc: CFAllocatorRef,
        chars: *const u16,
        num_chars: CFIndex,
    ) -> CFStringRef;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> Boolean;
    fn CFURLGetFileSystemRepresentation(
        url: CFURLRef,
        resolve_against_base: Boolean,
        buffer: *mut u8,
        max_buf_len: CFIndex,
    ) -> Boolean;
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontURLAttribute: CFStringRef;
    fn CTFontCreateWithName(
        name: CFStringRef,
        size: f64,
        matrix: *const c_void,
    ) -> CTFontRef;
    fn CTFontCreateForString(
        current_font: CTFontRef,
        string: CFStringRef,
        range: CFRange,
    ) -> CTFontRef;
    fn CTFontCopyAttribute(font: CTFontRef, attribute: CFStringRef) -> CFTypeRef;
    fn CTFontCopyPostScriptName(font: CTFontRef) -> CFStringRef;
}

struct CfOwned(CFTypeRef);

impl CfOwned {
    fn new(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: `self.0` was created/copied by CoreFoundation/CoreText and is non-null.
        unsafe { CFRelease(self.0) };
    }
}

fn cf_string(s: &str) -> Option<CfOwned> {
    let utf16: Vec<u16> = s.encode_utf16().collect();
    // SAFETY: `utf16` stays valid for the duration of the call.
    let raw = unsafe {
        CFStringCreateWithCharacters(ptr::null(), utf16.as_ptr(), utf16.len() as CFIndex)
    };
    CfOwned::new(raw)
}

fn cf_string_to_rust(string: CFStringRef) -> Option<String> {
    let mut buf = [0_i8; 512];
    // SAFETY: `string` is a valid CFStringRef and `buf` has length `buf.len()`.
    let ok = unsafe {
        CFStringGetCString(
            string,
            buf.as_mut_ptr(),
            buf.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: `CFStringGetCString` NUL-terminates on success.
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
    cstr.to_str().ok().map(str::to_owned)
}

fn cf_url_to_path(url: CFURLRef) -> Option<PathBuf> {
    let mut buf = [0_u8; 4096];
    // SAFETY: `url` is a valid CFURLRef and `buf` has length `buf.len()`.
    let ok = unsafe {
        CFURLGetFileSystemRepresentation(url, 1, buf.as_mut_ptr(), buf.len() as CFIndex)
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let text = std::str::from_utf8(&buf[..len]).ok()?;
    Some(PathBuf::from(text))
}

/// Ask macOS CoreText which installed font file (and PostScript face name)
/// should draw `ch`. Returns `None` if CoreText falls back to `LastResort` or
/// can't locate a backing file.
pub(crate) fn fallback_font_for_char(ch: char) -> Option<(PathBuf, Option<String>)> {
    let base_name = cf_string("Menlo")?;
    // SAFETY: `base_name` is a valid CFStringRef; matrix may be NULL.
    let base = CfOwned::new(unsafe { CTFontCreateWithName(base_name.as_ptr(), 14.0, ptr::null()) })?;

    let mut utf16 = [0_u16; 2];
    let encoded = ch.encode_utf16(&mut utf16);
    // SAFETY: `encoded` stays valid for the duration of the call.
    let target = CfOwned::new(unsafe {
        CFStringCreateWithCharacters(ptr::null(), encoded.as_ptr(), encoded.len() as CFIndex)
    })?;
    let range = CFRange {
        location: 0,
        length: encoded.len() as CFIndex,
    };
    // SAFETY: `base` and `target` are valid CoreText/CoreFoundation refs.
    let matched = CfOwned::new(unsafe { CTFontCreateForString(base.as_ptr(), target.as_ptr(), range) })?;

    // SAFETY: `matched` is a valid CTFontRef.
    let postscript = CfOwned::new(unsafe { CTFontCopyPostScriptName(matched.as_ptr()) })
        .and_then(|s| cf_string_to_rust(s.as_ptr()));
    if let Some(ref ps) = postscript
        && (ps.contains("LastResort") || ps == "AppleColorEmoji")
    {
        return None;
    }

    // SAFETY: `matched` is valid and `kCTFontURLAttribute` is a framework constant.
    let url = CfOwned::new(unsafe { CTFontCopyAttribute(matched.as_ptr(), kCTFontURLAttribute) })?;
    let path = cf_url_to_path(url.as_ptr())?;
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains("LastResort") || n.contains("Apple Color Emoji"))
    {
        return None;
    }
    Some((path, postscript))
}
