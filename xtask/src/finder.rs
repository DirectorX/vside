//! Finder's public Apple-event interface, directly from Rust. No AppleScript
//! interpreter, Objective-C runtime bindings, or third-party dependencies.
use crate::{Result, ensure, process};
use std::{ffi::c_void, os::unix::ffi::OsStrExt, path::Path, ptr, thread, time::Duration};

#[repr(C, packed(2))]
struct RawDesc {
    kind: u32,
    data: *mut c_void,
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn AECreateDesc(kind: u32, data: *const c_void, size: isize, result: *mut RawDesc) -> i16;

    fn AEDisposeDesc(desc: *mut RawDesc) -> i16;

    fn AECreateList(data: *const c_void, size: isize, record: u8, result: *mut RawDesc) -> i16;

    fn AEPutDesc(list: *mut RawDesc, index: isize, value: *const RawDesc) -> i16;

    fn AECoerceDesc(desc: *const RawDesc, kind: u32, result: *mut RawDesc) -> i16;

    fn CreateObjSpecifier(
        class: u32,
        container: *mut RawDesc,
        form: u32,
        key: *mut RawDesc,
        dispose: u8,
        result: *mut RawDesc,
    ) -> i16;

    fn AECreateAppleEvent(
        class: u32,
        id: u32,
        target: *const RawDesc,
        return_id: i16,
        transaction: i32,
        result: *mut RawDesc,
    ) -> i16;

    fn AEPutParamDesc(event: *mut RawDesc, key: u32, value: *const RawDesc) -> i16;

    fn AESendMessage(event: *const RawDesc, reply: *mut RawDesc, mode: i32, timeout: isize) -> i32;

    fn AEGetParamDesc(event: *const RawDesc, key: u32, kind: u32, result: *mut RawDesc) -> i16;

    fn AEGetParamPtr(
        event: *const RawDesc,
        key: u32,
        kind: u32,
        actual_kind: *mut u32,
        data: *mut c_void,
        maximum: isize,
        size: *mut isize,
    ) -> i16;
}

const fn code(value: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*value)
}

fn checked(status: impl Into<i32>, operation: &str) -> Result {
    let status = status.into();
    ensure(
        status == 0,
        format!("{operation}: Apple-event error {status}"),
    )
}

struct Desc(RawDesc);

impl Desc {
    fn empty() -> Self {
        Self(RawDesc {
            kind: code(b"null"),
            data: ptr::null_mut(),
        })
    }

    fn bytes(kind: &[u8; 4], bytes: &[u8]) -> Result<Self> {
        let mut out = Self::empty();
        // SAFETY: live input slice and initialized, uniquely owned output descriptor.
        checked(
            unsafe {
                AECreateDesc(
                    code(kind),
                    bytes.as_ptr().cast(),
                    bytes.len().try_into()?,
                    &mut out.0,
                )
            },
            "AECreateDesc",
        )?;
        Ok(out)
    }

    fn number(value: i32) -> Result<Self> {
        Self::bytes(b"long", &value.to_ne_bytes())
    }

    fn kind(kind: &[u8; 4]) -> Result<Self> {
        Self::bytes(b"type", &code(kind).to_ne_bytes())
    }

    fn enumeration(value: &[u8; 4]) -> Result<Self> {
        Self::bytes(b"enum", &code(value).to_ne_bytes())
    }

    fn boolean(value: bool) -> Result<Self> {
        Self::bytes(b"bool", &[u8::from(value)])
    }

    fn list(values: &[i32]) -> Result<Self> {
        let mut out = Self::empty();
        // SAFETY: no factoring data; output initialized and exclusively owned.
        checked(
            unsafe { AECreateList(ptr::null(), 0, 0, &mut out.0) },
            "AECreateList",
        )?;
        for (index, value) in values.iter().enumerate() {
            let value = Self::number(*value)?;
            // SAFETY: both descriptors live; list mutable, one-based valid index.
            checked(
                unsafe { AEPutDesc(&mut out.0, (index + 1).try_into()?, &value.0) },
                "AEPutDesc",
            )?;
        }
        Ok(out)
    }

    fn object(class: &[u8; 4], container: &Self, form: &[u8; 4], key: &Self) -> Result<Self> {
        let mut out = Self::empty();
        // SAFETY: valid live descriptors. disposeInputs=false copies them without
        // modifying/freeing borrowed inputs; output owns its newly allocated data.
        checked(
            unsafe {
                CreateObjSpecifier(
                    code(class),
                    (&container.0 as *const RawDesc).cast_mut(),
                    code(form),
                    (&key.0 as *const RawDesc).cast_mut(),
                    0,
                    &mut out.0,
                )
            },
            "CreateObjSpecifier",
        )?;
        Ok(out)
    }

    fn property(&self, key: &[u8; 4]) -> Result<Self> {
        Self::object(b"prop", self, b"prop", &Self::kind(key)?)
    }

    fn parameter(&self, key: &[u8; 4]) -> Result<Self> {
        let mut out = Self::empty();
        // SAFETY: valid reply; output receives an independently owned descriptor.
        checked(
            unsafe { AEGetParamDesc(&self.0, code(key), code(b"****"), &mut out.0) },
            "AEGetParamDesc",
        )?;
        Ok(out)
    }

    fn file(path: &Path) -> Result<Self> {
        let mut url = String::from("file://");
        for byte in path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(byte) {
                url.push(*byte as char);
            } else {
                use std::fmt::Write;
                write!(url, "%{byte:02X}")?;
            }
        }
        let file = Self::bytes(b"furl", url.as_bytes())?;
        let mut alias = Self::empty();
        // SAFETY: valid descriptors; conversion copies, never consumes file.
        if unsafe { AECoerceDesc(&file.0, code(b"alis"), &mut alias.0) } == 0 {
            Ok(alias)
        } else {
            Ok(file)
        }
    }
}

impl Drop for Desc {
    fn drop(&mut self) {
        // SAFETY: each wrapper exclusively owns a descriptor, including null ones.
        unsafe {
            AEDisposeDesc(&mut self.0);
        }
    }
}

fn send(class: &[u8; 4], id: &[u8; 4], params: &[(&[u8; 4], &Desc)]) -> Result<Desc> {
    process::check_cancelled()?;
    send_event(class, id, params)
}

fn send_event(class: &[u8; 4], id: &[u8; 4], params: &[(&[u8; 4], &Desc)]) -> Result<Desc> {
    let target = Desc::bytes(b"bund", b"com.apple.finder")?;
    let mut event = Desc::empty();
    let mut reply = Desc::empty();
    // SAFETY: initialized live descriptors; auto-generated return ID, no transaction.
    checked(
        unsafe { AECreateAppleEvent(code(class), code(id), &target.0, -1, 0, &mut event.0) },
        "AECreateAppleEvent",
    )?;

    for (key, value) in params {
        // SAFETY: event uniquely owned; parameters copied from live descriptors.
        checked(
            unsafe { AEPutParamDesc(&mut event.0, code(key), &value.0) },
            "AEPutParamDesc",
        )?;
    }
    // SAFETY: owned event/reply. Wait for reply, allow UI interaction (permissions),
    // bounded 30-second timeout expressed in 60 Hz ticks.
    checked(
        unsafe { AESendMessage(&event.0, &mut reply.0, 0x23, 30 * 60) },
        "Sending Finder event",
    )?;

    let mut error: i32 = 0;
    let mut size = 0;
    // SAFETY: correctly sized i32 output buffer; optional actual-type output null.
    let status = unsafe {
        AEGetParamPtr(
            &reply.0,
            code(b"errn"),
            code(b"long"),
            ptr::null_mut(),
            (&mut error as *mut i32).cast(),
            4,
            &mut size,
        )
    };

    if status != -1701 {
        checked(status, "Reading Finder reply")?;
        checked(error, "Finder command")?;
    }

    Ok(reply)
}

fn set(object: &Desc, property: &[u8; 4], value: &Desc) -> Result {
    send(
        b"core",
        b"setd",
        &[(b"----", &object.property(property)?), (b"data", value)],
    )?;
    Ok(())
}

struct Window(Desc, bool);

impl Drop for Window {
    fn drop(&mut self) {
        // Close only the freshly created installer window, including on failure.
        // Cleanup must run even when Ctrl-C cancelled the packaging task.
        if !self.1 {
            let _ = close(&self.0);
        }
    }
}

fn close(window: &Desc) -> Result {
    // Cleanup ignores cancellation but still validates Finder's reply.
    send_event(b"core", b"clos", &[(b"----", window)])?;
    Ok(())
}

pub fn layout(mount: &Path) -> Result {
    let reply = send(b"core", b"crel", &[(b"kocl", &Desc::kind(b"brow")?)])?;
    let mut window = Window(reply.parameter(b"----")?, false);
    let folder = Desc::file(mount)?;
    set(&window.0, b"fvtg", &folder)?;
    set(&window.0, b"pvew", &Desc::enumeration(b"icnv")?)?;

    for property in [b"tbvi", b"stvi", b"pbvi"] {
        set(&window.0, property, &Desc::boolean(false)?)?;
    }

    set(&window.0, b"pbnd", &Desc::list(&[120, 120, 800, 590])?)?;
    let options = window.0.property(b"icop")?;
    set(&options, b"iarr", &Desc::enumeration(b"narr")?)?;
    set(&options, b"lvis", &Desc::number(96)?)?;
    set(&options, b"fsiz", &Desc::number(14)?)?;
    set(
        &options,
        b"ibkg",
        &Desc::file(&mount.join(".background/installer.tiff"))?,
    )?;
    let target =
        send(b"core", b"getd", &[(b"----", &window.0.property(b"fvtg")?)])?.parameter(b"----")?;

    for (name, x) in [("vside.app", 160), ("Applications", 520)] {
        let item = Desc::object(
            b"cobj",
            &target,
            b"name",
            &Desc::bytes(b"utf8", name.as_bytes())?,
        )?;
        set(&item, b"posn", &Desc::list(&[x, 220])?)?;
    }

    send(
        b"fndr",
        b"fupd",
        &[(b"----", &folder), (b"reg?", &Desc::boolean(false)?)],
    )?;

    thread::sleep(Duration::from_secs(2));
    close(&window.0)?;
    window.1 = true; // Finder window closed; descriptor still drops normally.

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptor_matches_macos_abi_and_owns_native_values() {
        assert_eq!(std::mem::size_of::<RawDesc>(), 12);
        assert_eq!(std::mem::align_of::<RawDesc>(), 2);
        Desc::list(&[120, 120, 800, 590]).unwrap();
        Desc::kind(b"brow").unwrap();
    }
}
