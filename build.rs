//! Writes emo's Windows resources, the icon, the manifest and the version, into a `.res` file and
//! links it into each exe. No resource compiler is needed: the format is written here. Windows'
//! own shader compiler turns the rings' shaders into bytecode, so emo compiles nothing at launch.

use std::env;
use std::ffi::{c_char, c_void, CString};
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;
/// English (United States), the language the version strings are in.
const LANGUAGE: u16 = 0x0409;

/// Per-monitor display scaling, Windows' version 6 controls (the link box's placeholder), and
/// Windows 10 and 11.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/ui/stage.hlsl");
    shaders();
    println!("cargo:rerun-if-changed=icons/icon.ico");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let icon = fs::read("icons/icon.ico").expect("icons/icon.ico");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let mut res = Vec::new();
    // A 32-bit resource file starts with an empty entry.
    entry(&mut res, 0, 0, 0, &[]);
    icons(&mut res, &icon);
    entry(&mut res, RT_MANIFEST, 1, 0, MANIFEST.as_bytes());
    entry(&mut res, RT_VERSION, 1, LANGUAGE, &version_info(&version));
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("emo.res");
    fs::write(&out, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Compiles `src/ui/stage.hlsl`: `OUT_DIR/<name>.cso` for each of its shaders.
fn shaders() {
    let source = fs::read("src/ui/stage.hlsl").expect("src/ui/stage.hlsl");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    for (name, target) in [
        ("vsRing", "vs_4_0"),
        ("psRing", "ps_4_0"),
        ("vsAll", "vs_4_0"),
        ("psSky", "ps_4_0"),
    ] {
        fs::write(out.join(format!("{name}.cso")), compile(&source, name, target)).unwrap();
    }
}

fn compile(source: &[u8], name: &str, target: &str) -> Vec<u8> {
    const OPTIMIZE_MOST: u32 = 1 << 15;
    let (entry, target) = (CString::new(name).unwrap(), CString::new(target).unwrap());
    let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
    unsafe {
        let result = D3DCompile(
            source.as_ptr() as *const c_void,
            source.len(),
            c"stage.hlsl".as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry.as_ptr(),
            target.as_ptr(),
            OPTIMIZE_MOST,
            0,
            &mut code,
            &mut errors,
        );
        if result < 0 || code.is_null() {
            let why = if errors.is_null() { Vec::new() } else { bytes(errors) };
            panic!("stage.hlsl, {name}: {}", String::from_utf8_lossy(&why));
        }
        bytes(code)
    }
}

/// A `ID3DBlob`, as much of it as is used here. It's never released: the build script ends.
#[repr(C)]
struct Blob {
    methods: *const BlobMethods,
}

#[repr(C)]
struct BlobMethods {
    unknown: [*const c_void; 3],
    pointer: unsafe extern "system" fn(*mut Blob) -> *const u8,
    size: unsafe extern "system" fn(*mut Blob) -> usize,
}

unsafe fn bytes(blob: *mut Blob) -> Vec<u8> {
    unsafe {
        let methods = &*(*blob).methods;
        std::slice::from_raw_parts((methods.pointer)(blob), (methods.size)(blob)).to_vec()
    }
}

#[link(name = "d3dcompiler_47", kind = "raw-dylib")]
unsafe extern "system" {
    #[allow(clippy::too_many_arguments)]
    fn D3DCompile(
        source: *const c_void,
        size: usize,
        name: *const c_char,
        defines: *const c_void,
        include: *mut c_void,
        entry: *const c_char,
        target: *const c_char,
        flags: u32,
        effect_flags: u32,
        code: *mut *mut Blob,
        errors: *mut *mut Blob,
    ) -> i32;
}

/// One resource, by type and id numbers.
fn entry(res: &mut Vec<u8>, kind: u16, id: u16, language: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes()); // the header's size
    res.extend([0xFFFF, kind, 0xFFFF, id].iter().flat_map(|v: &u16| v.to_le_bytes()));
    res.extend(0u32.to_le_bytes()); // data version
    res.extend(0x1030u16.to_le_bytes()); // movable, pure, discardable
    res.extend(language.to_le_bytes());
    res.extend(0u32.to_le_bytes()); // version
    res.extend(0u32.to_le_bytes()); // characteristics
    res.extend(data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}

/// The `.ico` file's images as icon resources 1..n, and their directory as group icon 1.
fn icons(res: &mut Vec<u8>, ico: &[u8]) {
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let dir = &ico[6 + i * 16..6 + (i + 1) * 16];
        let size = u32::from_le_bytes(dir[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(dir[12..16].try_into().unwrap()) as usize;
        entry(res, RT_ICON, i as u16 + 1, 0, &ico[offset..offset + size]);
        // The group's entry is the file's entry with the resource id in place of the offset.
        group.extend(&dir[..12]);
        group.extend((i as u16 + 1).to_le_bytes());
    }
    entry(res, RT_GROUP_ICON, 1, 0, &group);
}

/// A VS_VERSIONINFO block: the version as numbers, and the strings Explorer and Task Manager show.
fn version_info(version: &str) -> Vec<u8> {
    let numbers: Vec<u32> = version
        .split(['.', '-'])
        .take(3)
        .map(|n| n.parse().unwrap_or(0))
        .chain([0, 0, 0])
        .take(3)
        .collect();
    let (ms, ls) = ((numbers[0] << 16) | numbers[1], numbers[2] << 16);
    let mut fixed = Vec::new();
    for value in [
        0xFEEF04BD,
        0x0001_0000,
        ms,
        ls,
        ms,
        ls,
        0x3F,
        0,
        0x0004_0004,
        1,
        0,
        0,
        0u32,
    ] {
        fixed.extend(value.to_le_bytes());
    }
    let strings = [
        ("CompanyName", "emo"),
        ("FileDescription", "emo"),
        ("FileVersion", version),
        ("InternalName", "emo"),
        ("LegalCopyright", "MIT licence"),
        ("OriginalFilename", "emo.exe"),
        ("ProductName", "emo"),
        ("ProductVersion", version),
    ];
    let table = node(
        "040904b0",
        Value::None,
        strings
            .iter()
            .map(|(k, v)| node(k, Value::Text(v), Vec::new()))
            .collect(),
    );
    let string_info = node("StringFileInfo", Value::None, vec![table]);
    let translation = node("Translation", Value::Bytes(&0x04B0_0409u32.to_le_bytes()), Vec::new());
    let var_info = node("VarFileInfo", Value::None, vec![translation]);
    node("VS_VERSION_INFO", Value::Bytes(&fixed), vec![string_info, var_info])
}

enum Value<'a> {
    None,
    Bytes(&'a [u8]),
    Text(&'a str),
}

/// One block of a version resource: its length, its value's length, its type, its key, its value
/// and its children, each aligned to 4 bytes.
fn node(key: &str, value: Value, children: Vec<Vec<u8>>) -> Vec<u8> {
    let align = |b: &mut Vec<u8>| {
        while b.len() % 4 != 0 {
            b.push(0);
        }
    };
    let (bytes, value_length, text) = match value {
        Value::None => (Vec::new(), 0, true),
        Value::Bytes(b) => (b.to_vec(), b.len(), false),
        Value::Text(t) => {
            let wide: Vec<u8> = t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            let chars = wide.len() / 2;
            (wide, chars, true)
        }
    };
    let mut block = vec![0, 0];
    block.extend((value_length as u16).to_le_bytes());
    block.extend((text as u16).to_le_bytes());
    block.extend(key.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    align(&mut block);
    block.extend(bytes);
    for child in children {
        align(&mut block);
        block.extend(child);
    }
    let length = block.len() as u16;
    block[..2].copy_from_slice(&length.to_le_bytes());
    block
}
