//! The libintl functions of gettext-rs on Android, which has no libintl.
//!
//! The Android build links proxy-libintl, the libintl of the GLib
//! subproject, whose header renames the functions (`textdomain` is
//! `g_libintl_textdomain`, and so on). gettext-sys declares the usual names,
//! so they are defined here and forward to proxy-libintl. proxy-libintl
//! returns the untranslated strings until a real libintl is shipped.

use std::ffi::c_char;
use std::ffi::c_int;
use std::ffi::c_ulong;

#[link(name = "intl")]
extern "C" {
    fn g_libintl_gettext(msgid: *const c_char) -> *mut c_char;
    fn g_libintl_dgettext(domain: *const c_char, msgid: *const c_char) -> *mut c_char;
    fn g_libintl_dcgettext(
        domain: *const c_char,
        msgid: *const c_char,
        category: c_int,
    ) -> *mut c_char;
    fn g_libintl_ngettext(msgid1: *const c_char, msgid2: *const c_char, n: c_ulong) -> *mut c_char;
    fn g_libintl_dngettext(
        domain: *const c_char,
        msgid1: *const c_char,
        msgid2: *const c_char,
        n: c_ulong,
    ) -> *mut c_char;
    fn g_libintl_dcngettext(
        domain: *const c_char,
        msgid1: *const c_char,
        msgid2: *const c_char,
        n: c_ulong,
        category: c_int,
    ) -> *mut c_char;
    fn g_libintl_textdomain(domain: *const c_char) -> *mut c_char;
    fn g_libintl_bindtextdomain(domain: *const c_char, dir: *const c_char) -> *mut c_char;
    fn g_libintl_bind_textdomain_codeset(
        domain: *const c_char,
        codeset: *const c_char,
    ) -> *mut c_char;
}

#[no_mangle]
unsafe extern "C" fn gettext(msgid: *const c_char) -> *mut c_char {
    g_libintl_gettext(msgid)
}

#[no_mangle]
unsafe extern "C" fn dgettext(domain: *const c_char, msgid: *const c_char) -> *mut c_char {
    g_libintl_dgettext(domain, msgid)
}

#[no_mangle]
unsafe extern "C" fn dcgettext(
    domain: *const c_char,
    msgid: *const c_char,
    category: c_int,
) -> *mut c_char {
    g_libintl_dcgettext(domain, msgid, category)
}

#[no_mangle]
unsafe extern "C" fn ngettext(
    msgid1: *const c_char,
    msgid2: *const c_char,
    n: c_ulong,
) -> *mut c_char {
    g_libintl_ngettext(msgid1, msgid2, n)
}

#[no_mangle]
unsafe extern "C" fn dngettext(
    domain: *const c_char,
    msgid1: *const c_char,
    msgid2: *const c_char,
    n: c_ulong,
) -> *mut c_char {
    g_libintl_dngettext(domain, msgid1, msgid2, n)
}

#[no_mangle]
unsafe extern "C" fn dcngettext(
    domain: *const c_char,
    msgid1: *const c_char,
    msgid2: *const c_char,
    n: c_ulong,
    category: c_int,
) -> *mut c_char {
    g_libintl_dcngettext(domain, msgid1, msgid2, n, category)
}

#[no_mangle]
unsafe extern "C" fn textdomain(domain: *const c_char) -> *mut c_char {
    g_libintl_textdomain(domain)
}

#[no_mangle]
unsafe extern "C" fn bindtextdomain(domain: *const c_char, dir: *const c_char) -> *mut c_char {
    g_libintl_bindtextdomain(domain, dir)
}

#[no_mangle]
unsafe extern "C" fn bind_textdomain_codeset(
    domain: *const c_char,
    codeset: *const c_char,
) -> *mut c_char {
    g_libintl_bind_textdomain_codeset(domain, codeset)
}
