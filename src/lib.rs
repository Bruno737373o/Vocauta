use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString, c_char};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static LAST_ERROR: OnceLock<Mutex<CString>> = OnceLock::new();

fn set_error(msg: impl Into<String>) {
    let clean = msg.into().replace('\0', " ");
    let cstr = CString::new(clean).unwrap_or_else(|_| CString::new("unknown error").unwrap());
    let cell = LAST_ERROR.get_or_init(|| Mutex::new(CString::new("").unwrap()));
    if let Ok(mut guard) = cell.lock() {
        *guard = cstr;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum BankFamily {
    Unknown,
    Vocaloid4,
    Vocaloid6,
    OpenWav,
}

pub struct VoiceHandle {
    pub dir: PathBuf,
    pub family: BankFamily,
    pub name: String,
    pub encrypted_hint: bool,
    pub has_open_wavs: bool,
}

#[derive(Serialize)]
struct SpeakerInfo {
    id: String,
    name: String,
    family: String,
    encrypted: bool,
}

#[derive(Deserialize)]
struct RenderScore {
    #[serde(default)]
    sample_rate: u32,
    #[serde(default)]
    notes: Vec<RenderNote>,
}

#[derive(Deserialize)]
struct RenderNote {
    #[serde(default)]
    start_sec: f64,
    #[serde(default)]
    duration_sec: f64,
    #[serde(default)]
    midi_tone: f32,
    #[serde(default)]
    lyric: String,
    #[serde(default)]
    phoneme: String,
}

fn scan_bank(dir: &Path) -> Result<VoiceHandle, String> {
    if !dir.is_dir() {
        return Err(format!("Bank directory not found: {}", dir.display()));
    }

    let name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Vocaloid".to_string());

    let mut has_v4 = false;
    let mut has_v6 = false;
    let mut has_open_wavs = false;

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            match ext.as_str() {
                "ddb" | "ddi" | "vvd" | "vdb" => has_v4 = true,
                "v6" | "v6db" | "vvoice" | "vpr" | "onnx" => has_v6 = true,
                "wav" => has_open_wavs = true,
                _ => {}
            }
        }
    }

    let family = if has_v6 {
        BankFamily::Vocaloid6
    } else if has_v4 {
        BankFamily::Vocaloid4
    } else if has_open_wavs {
        BankFamily::OpenWav
    } else {
        BankFamily::Unknown
    };

    let encrypted_hint = matches!(family, BankFamily::Vocaloid4 | BankFamily::Vocaloid6) && !has_open_wavs;

    Ok(VoiceHandle {
        dir: dir.to_path_buf(),
        family,
        name,
        encrypted_hint,
        has_open_wavs,
    })
}

fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2.0f32.powf((midi - 69.0) / 12.0)
}

#[no_mangle]
pub extern "C" fn ve_abi_version() -> u32 {
    1
}

#[no_mangle]
pub extern "C" fn ve_last_error() -> *const c_char {
    let cell = LAST_ERROR.get_or_init(|| Mutex::new(CString::new("").unwrap()));
    match cell.lock() {
        Ok(guard) => guard.as_ptr(),
        Err(_) => std::ptr::null(),
    }
}

#[no_mangle]
pub extern "C" fn ve_voice_open(bank_dir: *const c_char) -> *mut VoiceHandle {
    if bank_dir.is_null() {
        set_error("bank_dir is null");
        return std::ptr::null_mut();
    }
    let dir_str = match unsafe { CStr::from_ptr(bank_dir) }.to_str() {
        Ok(s) => s,
        Err(e) => {
            set_error(format!("invalid UTF-8 bank_dir: {e}"));
            return std::ptr::null_mut();
        }
    };
    match scan_bank(Path::new(dir_str)) {
        Ok(handle) => Box::into_raw(Box::new(handle)),
        Err(err) => {
            set_error(err);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn ve_voice_close(handle: *mut VoiceHandle) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle));
        }
    }
}

#[no_mangle]
pub extern "C" fn ve_speakers(handle: *const VoiceHandle) -> *mut c_char {
    if handle.is_null() {
        set_error("voice handle is null");
        return std::ptr::null_mut();
    }
    let voice = unsafe { &*handle };
    let family = match voice.family {
        BankFamily::Vocaloid4 => "vocaloid4",
        BankFamily::Vocaloid6 => "vocaloid6",
        BankFamily::OpenWav => "open_wav",
        BankFamily::Unknown => "unknown",
    };
    let list = vec![SpeakerInfo {
        id: "default".to_string(),
        name: voice.name.clone(),
        family: family.to_string(),
        encrypted: voice.encrypted_hint,
    }];
    match serde_json::to_string(&list) {
        Ok(json) => CString::new(json).map(CString::into_raw).unwrap_or(std::ptr::null_mut()),
        Err(e) => {
            set_error(e.to_string());
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn ve_phonemize(
    _handle: *const VoiceHandle,
    lyric: *const c_char,
    lang: *const c_char,
) -> *mut c_char {
    if lyric.is_null() {
        set_error("lyric is null");
        return std::ptr::null_mut();
    }
    let lyric_str = unsafe { CStr::from_ptr(lyric) }.to_string_lossy();
    let lang_str = if lang.is_null() {
        "en".to_string()
    } else {
        unsafe { CStr::from_ptr(lang) }.to_string_lossy().into_owned()
    };
    let out = format!("{lang_str}:{}", lyric_str.trim().to_ascii_lowercase());
    CString::new(out).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

/// Renderiza apenas bancos abertos/não criptografados.
/// Bancos comerciais protegidos retornam NULL com diagnóstico claro em `ve_last_error()`.
#[no_mangle]
pub extern "C" fn ve_render(
    handle: *const VoiceHandle,
    score_json: *const c_char,
    out_len: *mut usize,
) -> *mut f32 {
    if handle.is_null() || score_json.is_null() || out_len.is_null() {
        set_error("null argument passed to ve_render");
        return std::ptr::null_mut();
    }
    let voice = unsafe { &*handle };
    if voice.encrypted_hint {
        set_error(format!(
            "Bank '{}' ({:?}) appears to be a protected/proprietary Vocaloid bank without open WAV/ONNX models. Clean-room engine does not bypass DRM.",
            voice.name, voice.family
        ));
        return std::ptr::null_mut();
    }

    let json = match unsafe { CStr::from_ptr(score_json) }.to_str() {
        Ok(s) => s,
        Err(e) => {
            set_error(format!("invalid UTF-8 score_json: {e}"));
            return std::ptr::null_mut();
        }
    };

    let score: RenderScore = match serde_json::from_str(json) {
        Ok(s) => s,
        Err(e) => {
            set_error(format!("invalid score JSON: {e}"));
            return std::ptr::null_mut();
        }
    };

    let sr = if score.sample_rate > 0 { score.sample_rate } else { 44100 };
    let total_sec = score
        .notes
        .iter()
        .map(|n| n.start_sec + n.duration_sec)
        .fold(0.0f64, f64::max);
    let total_samples = ((total_sec * sr as f64).ceil() as usize).max(1);
    let mut samples = vec![0.0f32; total_samples];

    // Síntese de referência limpa para bancos abertos (ponto de extensão para WAV/ONNX real).
    for note in &score.notes {
        if note.duration_sec <= 0.0 {
            continue;
        }
        let start = (note.start_sec * sr as f64).max(0.0) as usize;
        let end = ((note.start_sec + note.duration_sec) * sr as f64).ceil() as usize;
        let end = end.min(total_samples);
        if end <= start {
            continue;
        }
        let hz = midi_to_hz(note.midi_tone);
        let len = (end - start) as f32;
        let mut phase = 0.0f32;
        for (idx, s) in samples[start..end].iter_mut().enumerate() {
            let t = idx as f32 / len;
            let env = (t * 20.0).min(1.0) * ((1.0 - t) * 20.0).min(1.0);
            phase += std::f32::consts::TAU * hz / sr as f32;
            let sig = 0.65 * phase.sin() + 0.25 * (phase * 2.0).sin() + 0.10 * (phase * 3.0).sin();
            *s += sig * env * 0.25;
        }
    }

    samples.shrink_to_fit();
    let len = samples.len();
    let boxed = samples.into_boxed_slice();
    let ptr = Box::into_raw(boxed) as *mut f32;
    unsafe {
        *out_len = len;
    }
    ptr
}

#[no_mangle]
pub extern "C" fn ve_free_buffer(ptr: *mut f32, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    unsafe {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
    }
}

#[no_mangle]
pub extern "C" fn ve_free_string(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        drop(CString::from_raw(ptr));
    }
}
