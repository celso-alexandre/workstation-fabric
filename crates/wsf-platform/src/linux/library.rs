//! C libraries opened at run time, so that neither building nor starting this
//! program needs them.

use std::ffi::{CStr, c_void};

/// A struct of functions, found by name in a library that stays loaded.
macro_rules! library {
    ($api:ident = $file:literal {
        $(fn $function:ident($($argument:ty),* $(,)?) $(-> $result:ty)?;)+
    }) => {
        #[allow(non_snake_case)]
        struct $api {
            $($function: unsafe extern "C" fn($($argument),*) $(-> $result)?,)+
        }

        impl $api {
            fn get() -> wsf_core::Result<&'static $api> {
                static API: std::sync::OnceLock<Result<$api, String>> =
                    std::sync::OnceLock::new();
                let load = || {
                    let library = $crate::linux::library::open($file)?;
                    Ok($api {
                        $($function: {
                            let name = concat!(stringify!($function), "\0");
                            let symbol = $crate::linux::library::symbol(library, name)?;
                            // SAFETY: the C headers declare the function with
                            // these types, and the library is never unloaded.
                            unsafe {
                                std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    unsafe extern "C" fn($($argument),*) $(-> $result)?,
                                >(symbol)
                            }
                        },)+
                    })
                };
                API.get_or_init(load)
                    .as_ref()
                    .map_err(|why| wsf_core::Error::Unsupported(why.clone()))
            }
        }
    };
}
pub(super) use library;

/// C structs for which all zeros is a valid value.
///
/// # Safety
/// Only integers, nullable pointers, `Option`s of function pointers and
/// arrays and unions of them.
pub unsafe trait Blank: Sized {
    fn blank() -> Self {
        // SAFETY: the implementor says so.
        unsafe { std::mem::zeroed() }
    }
}

pub fn open(file: &CStr) -> Result<*mut c_void, String> {
    // SAFETY: a valid string. The initializers of the libraries named in this
    // crate have no demands on their caller.
    let library = unsafe { libc::dlopen(file.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    match library.is_null() {
        true => Err(format!(
            "{} is not installed or does not load",
            file.to_string_lossy()
        )),
        false => Ok(library),
    }
}

/// `name` ends with a zero byte.
pub fn symbol(library: *mut c_void, name: &str) -> Result<*mut c_void, String> {
    debug_assert!(name.ends_with('\0'));
    // SAFETY: an open library and a terminated string.
    let symbol = unsafe { libc::dlsym(library, name.as_ptr().cast()) };
    match symbol.is_null() {
        true => Err(format!("a library without {}", name.trim_end_matches('\0'))),
        false => Ok(symbol),
    }
}
