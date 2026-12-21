//! PipeWire's registry, its nodes and the link factory, reached through the
//! method tables of the core, the registry and a node (D54).
//! `pw_core_get_registry`, `pw_registry_add_listener`, `pw_registry_bind`,
//! `pw_node_add_listener` and `pw_core_create_object` are `static inline` in
//! the headers of PipeWire 1.0 and older, so no library exports them there:
//! they are called as those inline functions do, through `struct
//! spa_interface`, whose callbacks hold the method table and the first
//! argument. The tables' order, `struct pw_node_info` and the tables'
//! version fields (0) are the same in PipeWire 0.3.0, 1.0.0 and 1.6.2; the
//! structs are pinned against gcc.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

use super::graph::Wanted;
use crate::linux::pipewire::{Core, Hook, Unused};

pub(super) enum Registry {}
pub(super) enum Proxy {}

/// `struct spa_interface`, the start of every proxy.
#[repr(C)]
pub(super) struct Interface {
    pub(super) kind: *const c_char,
    pub(super) version: u32,
    pub(super) funcs: *const c_void,
    pub(super) data: *mut c_void,
}

/// `struct pw_core_methods`, version 0.
#[repr(C)]
pub(super) struct CoreMethods {
    pub(super) version: u32,
    pub(super) add_listener: Unused,
    pub(super) hello: Unused,
    pub(super) sync: Unused,
    pub(super) pong: Unused,
    pub(super) error: Unused,
    pub(super) get_registry: Option<unsafe extern "C" fn(*mut c_void, u32, usize) -> *mut Registry>,
    pub(super) create_object: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            u32,
            *const Dict,
            usize,
        ) -> *mut Proxy,
    >,
    pub(super) destroy: Unused,
}

/// `struct pw_registry_methods`, version 0.
#[repr(C)]
pub(super) struct RegistryMethods {
    pub(super) version: u32,
    pub(super) add_listener: Option<
        unsafe extern "C" fn(*mut c_void, *mut Hook, *const RegistryEvents, *mut c_void) -> c_int,
    >,
    pub(super) bind:
        Option<unsafe extern "C" fn(*mut c_void, u32, *const c_char, u32, usize) -> *mut Proxy>,
    pub(super) destroy: Unused,
}

/// `struct pw_node_methods`, version 0.
#[repr(C)]
pub(super) struct NodeMethods {
    pub(super) version: u32,
    pub(super) add_listener: Option<
        unsafe extern "C" fn(*mut c_void, *mut Hook, *const NodeEvents, *mut c_void) -> c_int,
    >,
    pub(super) subscribe_params: Unused,
    pub(super) enum_params: Unused,
    pub(super) set_param: Unused,
    pub(super) send_command: Unused,
}

/// `struct pw_node_events`, version 0.
#[repr(C)]
pub(super) struct NodeEvents {
    pub(super) version: u32,
    pub(super) info: Option<unsafe extern "C" fn(*mut c_void, *const NodeInfo)>,
    pub(super) param: Unused,
}

/// `struct pw_node_info`
#[repr(C)]
pub(super) struct NodeInfo {
    pub(super) id: u32,
    pub(super) max_input_ports: u32,
    pub(super) max_output_ports: u32,
    pub(super) change_mask: u64,
    pub(super) n_input_ports: u32,
    pub(super) n_output_ports: u32,
    pub(super) state: c_int,
    pub(super) error: *const c_char,
    pub(super) props: *const Dict,
    pub(super) params: *mut c_void,
    pub(super) n_params: u32,
}

/// `PW_NODE_CHANGE_MASK_PROPS`
pub(super) const NODE_PROPS_CHANGED: u64 = 1 << 3;

/// `struct pw_registry_events`, version 0.
#[repr(C)]
pub(super) struct RegistryEvents {
    pub(super) version: u32,
    pub(super) global:
        Option<unsafe extern "C" fn(*mut c_void, u32, u32, *const c_char, u32, *const Dict)>,
    pub(super) global_remove: Option<unsafe extern "C" fn(*mut c_void, u32)>,
}

/// `struct spa_dict`
#[repr(C)]
pub(super) struct Dict {
    pub(super) flags: u32,
    pub(super) n_items: u32,
    pub(super) items: *const DictItem,
}

/// `struct spa_dict_item`
#[repr(C)]
pub(super) struct DictItem {
    pub(super) key: *const c_char,
    pub(super) value: *const c_char,
}

/// `PW_VERSION_REGISTRY` of 0.3.x; newer servers accept it.
const REGISTRY_VERSION: u32 = 3;
/// `PW_VERSION_LINK`
const LINK_VERSION: u32 = 3;
/// `PW_VERSION_NODE`
const NODE_VERSION: u32 = 3;

/// The method table of `object`, a proxy, and the argument its methods take
/// first, as `spa_interface_call_res` finds them.
///
/// # Safety
/// `object` must be a live proxy whose methods are a `T`.
unsafe fn methods<'a, T>(object: *mut c_void) -> Option<(&'a T, *mut c_void)> {
    // SAFETY: every proxy starts with its interface, as the caller says.
    let interface = unsafe { &*object.cast::<Interface>() };
    // SAFETY: the table of that interface, which lives as long as the library.
    let table = unsafe { interface.funcs.cast::<T>().as_ref() }?;
    Some((table, interface.data))
}

/// `pw_core_get_registry`
///
/// # Safety
/// `core` must be a connected core, used on its loop's thread or before
/// the loop runs.
pub(super) unsafe fn get_registry(core: *mut Core) -> *mut Registry {
    // SAFETY: as the caller says.
    match unsafe { methods::<CoreMethods>(core.cast()) } {
        Some((m, data)) => match m.get_registry {
            // SAFETY: the method of the core, with its first argument.
            Some(get) => unsafe { get(data, REGISTRY_VERSION, 0) },
            None => ptr::null_mut(),
        },
        None => ptr::null_mut(),
    }
}

/// `pw_registry_add_listener`
///
/// # Safety
/// As for [`get_registry`]; `hook`, `events` and `data` must outlive the
/// registry.
pub(super) unsafe fn add_listener(
    registry: *mut Registry,
    hook: *mut Hook,
    events: &'static RegistryEvents,
    data: *mut c_void,
) -> c_int {
    // SAFETY: as the caller says.
    match unsafe { methods::<RegistryMethods>(registry.cast()) } {
        Some((m, this)) => match m.add_listener {
            // SAFETY: the method of the registry, with its first argument.
            Some(add) => unsafe { add(this, hook, events, data) },
            None => -1,
        },
        None => -1,
    }
}

/// `pw_registry_bind` for the node `id`: a proxy whose info carries all of
/// the node's properties, which its global does not.
///
/// # Safety
/// As for [`get_registry`].
pub(super) unsafe fn bind_node(registry: *mut Registry, id: u32) -> *mut Proxy {
    // SAFETY: as the caller says.
    let Some((m, this)) = (unsafe { methods::<RegistryMethods>(registry.cast()) }) else {
        return ptr::null_mut();
    };
    match m.bind {
        // SAFETY: the method of the registry; it copies the type.
        Some(bind) => unsafe {
            bind(
                this,
                id,
                c"PipeWire:Interface:Node".as_ptr(),
                NODE_VERSION,
                0,
            )
        },
        None => ptr::null_mut(),
    }
}

/// `pw_node_add_listener`
///
/// # Safety
/// As for [`get_registry`]; `node` must come from [`bind_node`], and
/// `hook` and `data` must outlive it.
pub(super) unsafe fn add_node_listener(
    node: *mut Proxy,
    hook: *mut Hook,
    events: &'static NodeEvents,
    data: *mut c_void,
) -> c_int {
    // SAFETY: as the caller says.
    match unsafe { methods::<NodeMethods>(node.cast()) } {
        Some((m, this)) => match m.add_listener {
            // SAFETY: the method of the node, with its first argument.
            Some(add) => unsafe { add(this, hook, events, data) },
            None => -1,
        },
        None => -1,
    }
}

/// Asks the link factory for `link`, gone with this connection (not
/// lingering) or when its proxy is destroyed. Null if the core refuses.
///
/// # Safety
/// As for [`get_registry`].
pub(super) unsafe fn create_link(core: *mut Core, link: &Wanted) -> *mut Proxy {
    let number = |n: u32| CString::new(n.to_string()).unwrap_or_default();
    let values = [
        number(link.output_node),
        number(link.output_port),
        number(link.input_node),
        number(link.input_port),
        CString::from(c"false"),
    ];
    let keys = [
        c"link.output.node",
        c"link.output.port",
        c"link.input.node",
        c"link.input.port",
        c"object.linger",
    ];
    let items: Vec<DictItem> = keys
        .iter()
        .zip(&values)
        .map(|(key, value)| DictItem {
            key: key.as_ptr(),
            value: value.as_ptr(),
        })
        .collect();
    let dict = Dict {
        flags: 0,
        n_items: items.len() as u32,
        items: items.as_ptr(),
    };
    // SAFETY: as the caller says.
    let Some((m, data)) = (unsafe { methods::<CoreMethods>(core.cast()) }) else {
        return ptr::null_mut();
    };
    let Some(create) = m.create_object else {
        return ptr::null_mut();
    };
    let (factory, kind) = (c"link-factory", c"PipeWire:Interface:Link");
    // SAFETY: the method of the core; it copies the strings and the
    // properties before it returns.
    unsafe {
        create(
            data,
            factory.as_ptr(),
            kind.as_ptr(),
            LINK_VERSION,
            &dict,
            0,
        )
    }
}

/// Looks up `key` in a dictionary.
///
/// # Safety
/// `dict` must be null or a dictionary whose strings are valid during the
/// lifetime of the result.
pub(super) unsafe fn lookup<'a>(dict: *const Dict, key: &str) -> Option<&'a str> {
    // SAFETY: as the caller says.
    let dict = unsafe { dict.as_ref() }?;
    if dict.items.is_null() {
        return None;
    }
    // SAFETY: `n_items` items, as the dictionary says.
    let items = unsafe { std::slice::from_raw_parts(dict.items, dict.n_items as usize) };
    items.iter().find_map(|item| {
        if item.key.is_null() || item.value.is_null() {
            return None;
        }
        // SAFETY: C strings of the dictionary.
        let (k, v) = unsafe { (CStr::from_ptr(item.key), CStr::from_ptr(item.value)) };
        (k.to_bytes() == key.as_bytes())
            .then(|| v.to_str().ok())
            .flatten()
    })
}
