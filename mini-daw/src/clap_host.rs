//! Minimal CLAP host: load a `.clap` bundle, create a plugin, activate it and
//! run it as a node in the graph.
//!
//! Threading follows the CLAP rules:
//! - `ClapLibrary` and `ClapInstance` live on the main (control) thread. Load,
//!   create, init, activate, deactivate, destroy and `on_main_thread` happen
//!   there.
//! - `ClapProcessor` is the audio-thread side. It calls `start_processing` on
//!   its first block, `process` every block, and `stop_processing` from
//!   `Node::shutdown`, all on the audio thread.
//!
//! The processor holds the raw plugin pointer, so the instance must outlive
//! it: shut the engine down (which calls `Node::shutdown` on the audio thread)
//! and stop the audio backend before dropping the `ClapInstance`.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
    CLAP_EVENT_TRANSPORT, CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE,
    CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_LOOP_ACTIVE,
    CLAP_TRANSPORT_IS_PLAYING, clap_event_header, clap_event_midi, clap_event_note,
    clap_event_transport, clap_input_events, clap_output_events,
};
use clap_sys::ext::audio_ports::{
    CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_plugin_audio_ports,
};
use clap_sys::ext::thread_check::{CLAP_EXT_THREAD_CHECK, clap_host_thread_check};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process};
use clap_sys::version::{CLAP_VERSION, clap_version_is_compatible};

use crate::event::MidiEvent;
use crate::graph::{BlockInfo, Node};

/// Max events handed to the plugin per block.
const PLUGIN_EVENT_CAPACITY: usize = 1024;

// ---------------------------------------------------------------------------
// thread roles, for the host's thread-check extension

const ROLE_MAIN: u8 = 1;
const ROLE_AUDIO: u8 = 2;

thread_local! {
    static THREAD_ROLE: Cell<u8> = const { Cell::new(0) };
}

fn mark_thread(role: u8) {
    THREAD_ROLE.with(|r| r.set(role));
}

fn thread_role() -> u8 {
    THREAD_ROLE.with(|r| r.get())
}

unsafe fn c_string(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

// ---------------------------------------------------------------------------
// library

/// What a plugin in a `.clap` file says about itself.
#[derive(Debug, Clone)]
pub struct PluginDescriptor {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub description: String,
    pub features: Vec<String>,
}

/// A loaded `.clap` file. `clap_entry.init` runs on load and `deinit` on drop.
pub struct ClapLibrary {
    entry: *const clap_plugin_entry,
    path: PathBuf,
    // dropped last: the entry pointer points into it
    _lib: libloading::Library,
}

// The entry and factory are documented as thread-safe; we only use them from
// the main thread anyway.
unsafe impl Send for ClapLibrary {}
unsafe impl Sync for ClapLibrary {}

impl ClapLibrary {
    pub fn load(path: &Path) -> Result<Arc<Self>, String> {
        mark_thread(ROLE_MAIN);
        let lib = unsafe { libloading::Library::new(path) }
            .map_err(|e| format!("cannot load {}: {e}", path.display()))?;
        let entry: *const clap_plugin_entry = unsafe {
            let sym: libloading::Symbol<*const clap_plugin_entry> = lib
                .get(b"clap_entry")
                .map_err(|_| format!("{} is not a CLAP plugin (no clap_entry)", path.display()))?;
            *sym
        };
        if entry.is_null() {
            return Err("clap_entry is null".into());
        }
        let e = unsafe { &*entry };
        if !clap_version_is_compatible(e.clap_version) {
            return Err(format!(
                "plugin uses CLAP {}.{}.{}, not compatible with this host",
                e.clap_version.major, e.clap_version.minor, e.clap_version.revision
            ));
        }
        let cpath = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "plugin path contains a NUL byte")?;
        let init = e.init.ok_or("clap_entry has no init")?;
        if !unsafe { init(cpath.as_ptr()) } {
            return Err("clap_entry.init failed".into());
        }
        Ok(Arc::new(Self {
            entry,
            path: path.to_path_buf(),
            _lib: lib,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn factory(&self) -> Result<*const clap_plugin_factory, String> {
        let get = unsafe { (*self.entry).get_factory }.ok_or("clap_entry has no get_factory")?;
        let f = unsafe { get(CLAP_PLUGIN_FACTORY_ID.as_ptr()) } as *const clap_plugin_factory;
        if f.is_null() {
            Err("plugin has no plugin factory".into())
        } else {
            Ok(f)
        }
    }

    /// Lists the plugins in this file.
    pub fn descriptors(&self) -> Result<Vec<PluginDescriptor>, String> {
        let f = self.factory()?;
        let (count, get) = unsafe { ((*f).get_plugin_count, (*f).get_plugin_descriptor) };
        let (Some(count), Some(get)) = (count, get) else {
            return Err("plugin factory is incomplete".into());
        };
        let mut out = Vec::new();
        for i in 0..unsafe { count(f) } {
            let d = unsafe { get(f, i) };
            if d.is_null() {
                continue;
            }
            let d = unsafe { &*d };
            let mut features = Vec::new();
            if !d.features.is_null() {
                let mut p = d.features;
                while !unsafe { *p }.is_null() {
                    features.push(unsafe { c_string(*p) });
                    p = unsafe { p.add(1) };
                }
            }
            out.push(unsafe {
                PluginDescriptor {
                    id: c_string(d.id),
                    name: c_string(d.name),
                    vendor: c_string(d.vendor),
                    version: c_string(d.version),
                    description: c_string(d.description),
                    features,
                }
            });
        }
        Ok(out)
    }
}

impl Drop for ClapLibrary {
    fn drop(&mut self) {
        if let Some(deinit) = unsafe { (*self.entry).deinit } {
            unsafe { deinit() };
        }
    }
}

// ---------------------------------------------------------------------------
// host side of the plugin

struct HostState {
    callback_requested: AtomicBool,
    restart_requested: AtomicBool,
}

/// Boxed so its address is stable: the plugin keeps a pointer to `host`, and
/// `host.host_data` points back at this struct.
struct HostBox {
    host: clap_host,
    thread_check: clap_host_thread_check,
    state: HostState,
}

unsafe fn host_box<'a>(host: *const clap_host) -> Option<&'a HostBox> {
    if host.is_null() {
        return None;
    }
    let data = unsafe { (*host).host_data } as *const HostBox;
    if data.is_null() {
        None
    } else {
        Some(unsafe { &*data })
    }
}

unsafe extern "C" fn host_get_extension(
    host: *const clap_host,
    id: *const c_char,
) -> *const c_void {
    let Some(hb) = (unsafe { host_box(host) }) else {
        return ptr::null();
    };
    if id.is_null() {
        return ptr::null();
    }
    if unsafe { CStr::from_ptr(id) } == CLAP_EXT_THREAD_CHECK {
        &hb.thread_check as *const clap_host_thread_check as *const c_void
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn host_request_restart(host: *const clap_host) {
    if let Some(hb) = unsafe { host_box(host) } {
        hb.state.restart_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_request_process(_host: *const clap_host) {
    // we process every block anyway
}

unsafe extern "C" fn host_request_callback(host: *const clap_host) {
    if let Some(hb) = unsafe { host_box(host) } {
        hb.state.callback_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_is_main_thread(_host: *const clap_host) -> bool {
    thread_role() == ROLE_MAIN
}

unsafe extern "C" fn host_is_audio_thread(_host: *const clap_host) -> bool {
    thread_role() == ROLE_AUDIO
}

fn new_host_box() -> Box<HostBox> {
    let mut hb = Box::new(HostBox {
        host: clap_host {
            clap_version: CLAP_VERSION,
            host_data: ptr::null_mut(),
            name: c"mini-daw".as_ptr(),
            vendor: c"runedsp".as_ptr(),
            url: c"https://github.com/ValkyrieSentinel/runedsp".as_ptr(),
            version: c"0.1.0".as_ptr(),
            get_extension: Some(host_get_extension),
            request_restart: Some(host_request_restart),
            request_process: Some(host_request_process),
            request_callback: Some(host_request_callback),
        },
        thread_check: clap_host_thread_check {
            is_main_thread: Some(host_is_main_thread),
            is_audio_thread: Some(host_is_audio_thread),
        },
        state: HostState {
            callback_requested: AtomicBool::new(false),
            restart_requested: AtomicBool::new(false),
        },
    });
    let self_ptr = &mut *hb as *mut HostBox as *mut c_void;
    hb.host.host_data = self_ptr;
    hb
}

// ---------------------------------------------------------------------------
// plugin instance (main thread)

pub struct ClapInstance {
    plugin: *const clap_plugin,
    descriptor: PluginDescriptor,
    input_ports: Vec<u32>,
    output_ports: Vec<u32>,
    activated: bool,
    /// Set while the audio thread is between start and stop processing.
    processing: Arc<AtomicBool>,
    host: Box<HostBox>,
    lib: Arc<ClapLibrary>,
}

impl ClapInstance {
    /// Creates and initialises a plugin from the library: the one with
    /// `plugin_id`, or the first one in the file.
    pub fn new(lib: &Arc<ClapLibrary>, plugin_id: Option<&str>) -> Result<Self, String> {
        mark_thread(ROLE_MAIN);
        let descriptors = lib.descriptors()?;
        let descriptor = match plugin_id {
            Some(id) => descriptors
                .iter()
                .find(|d| d.id == id)
                .cloned()
                .ok_or_else(|| format!("no plugin with id {id:?} in {}", lib.path().display()))?,
            None => descriptors
                .first()
                .cloned()
                .ok_or_else(|| format!("{} contains no plugins", lib.path().display()))?,
        };

        let factory = lib.factory()?;
        let create =
            unsafe { (*factory).create_plugin }.ok_or("plugin factory has no create_plugin")?;
        let host = new_host_box();
        let cid =
            CString::new(descriptor.id.clone()).map_err(|_| "plugin id contains a NUL byte")?;
        let plugin = unsafe { create(factory, &host.host, cid.as_ptr()) };
        if plugin.is_null() {
            return Err(format!("could not create plugin {}", descriptor.id));
        }

        let mut inst = ClapInstance {
            plugin,
            descriptor,
            input_ports: Vec::new(),
            output_ports: Vec::new(),
            activated: false,
            processing: Arc::new(AtomicBool::new(false)),
            host,
            lib: lib.clone(),
        };
        let init = unsafe { (*plugin).init }.ok_or("plugin has no init")?;
        if !unsafe { init(plugin) } {
            return Err(format!(
                "plugin {} failed to initialise",
                inst.descriptor.id
            ));
        }
        inst.input_ports = inst.audio_ports(true);
        inst.output_ports = inst.audio_ports(false);
        match inst.output_ports.first() {
            None => {
                return Err(format!(
                    "plugin {} has no audio outputs",
                    inst.descriptor.id
                ));
            }
            Some(0) => {
                return Err(format!(
                    "plugin {}'s main output has no channels",
                    inst.descriptor.id
                ));
            }
            Some(_) => {}
        }
        Ok(inst)
    }

    pub fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    /// Channel count of each output port.
    pub fn output_ports(&self) -> &[u32] {
        &self.output_ports
    }

    pub fn input_ports(&self) -> &[u32] {
        &self.input_ports
    }

    fn extension<T>(&self, id: &CStr) -> Option<&T> {
        let get = unsafe { (*self.plugin).get_extension }?;
        let p = unsafe { get(self.plugin, id.as_ptr()) } as *const T;
        if p.is_null() {
            None
        } else {
            Some(unsafe { &*p })
        }
    }

    fn audio_ports(&self, is_input: bool) -> Vec<u32> {
        let Some(ext) = self.extension::<clap_plugin_audio_ports>(CLAP_EXT_AUDIO_PORTS) else {
            return Vec::new();
        };
        let (Some(count), Some(get)) = (ext.count, ext.get) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for i in 0..unsafe { count(self.plugin, is_input) } {
            let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
            if unsafe { get(self.plugin, i, is_input, &mut info) } {
                out.push(info.channel_count);
            }
        }
        out
    }

    /// Activates the plugin and returns the audio-thread processor. Every
    /// block passed to the processor must be at most `max_frames` long.
    pub fn activate(&mut self, sample_rate: f64, max_frames: u32) -> Result<ClapProcessor, String> {
        mark_thread(ROLE_MAIN);
        if self.activated {
            return Err("plugin is already active".into());
        }
        let max_frames = max_frames.max(1);
        let activate = unsafe { (*self.plugin).activate }.ok_or("plugin has no activate")?;
        if !unsafe { activate(self.plugin, sample_rate, 1, max_frames) } {
            return Err(format!(
                "plugin {} refused to activate at {sample_rate} Hz",
                self.descriptor.id
            ));
        }
        self.activated = true;
        Ok(ClapProcessor::new(
            self.plugin,
            self.descriptor.name.clone(),
            &self.input_ports,
            &self.output_ports,
            max_frames as usize,
            self.processing.clone(),
            self.lib.clone(),
        ))
    }

    /// Call regularly from the main thread. Runs the plugin's main-thread
    /// callback if it asked for one. Returns true if the plugin asked for a
    /// restart (not handled yet in stage 1, the caller may report it).
    pub fn poll_main_thread(&self) -> bool {
        mark_thread(ROLE_MAIN);
        if self
            .host
            .state
            .callback_requested
            .swap(false, Ordering::AcqRel)
            && let Some(f) = unsafe { (*self.plugin).on_main_thread }
        {
            unsafe { f(self.plugin) };
        }
        self.host
            .state
            .restart_requested
            .swap(false, Ordering::AcqRel)
    }
}

impl Drop for ClapInstance {
    fn drop(&mut self) {
        mark_thread(ROLE_MAIN);
        unsafe {
            if self.activated {
                if self.processing.load(Ordering::Acquire) {
                    // The audio thread is gone without calling shutdown. Stop
                    // here so the plugin is in a valid state to deactivate.
                    if let Some(stop) = (*self.plugin).stop_processing {
                        stop(self.plugin);
                    }
                    self.processing.store(false, Ordering::Release);
                }
                if let Some(deactivate) = (*self.plugin).deactivate {
                    deactivate(self.plugin);
                }
            }
            if let Some(destroy) = (*self.plugin).destroy {
                destroy(self.plugin);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// audio-thread processor

#[repr(C)]
#[derive(Clone, Copy)]
union ClapEvent {
    header: clap_event_header,
    note: clap_event_note,
    midi: clap_event_midi,
}

fn to_clap_event(ev: &MidiEvent) -> ClapEvent {
    let header = |size: usize, type_| clap_event_header {
        size: size as u32,
        time: ev.offset,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_,
        flags: 0,
    };
    let note = |type_, key: u8, vel: u8| ClapEvent {
        note: clap_event_note {
            header: header(std::mem::size_of::<clap_event_note>(), type_),
            note_id: -1,
            port_index: 0,
            channel: ev.channel() as i16,
            key: key as i16,
            velocity: vel as f64 / 127.0,
        },
    };
    if let Some((key, vel)) = ev.as_note_on() {
        note(CLAP_EVENT_NOTE_ON, key, vel)
    } else if let Some(key) = ev.as_note_off() {
        let release_vel = if ev.data[0] & 0xF0 == 0x80 {
            ev.data[2]
        } else {
            0
        };
        note(CLAP_EVENT_NOTE_OFF, key, release_vel)
    } else {
        ClapEvent {
            midi: clap_event_midi {
                header: header(std::mem::size_of::<clap_event_midi>(), CLAP_EVENT_MIDI),
                port_index: 0,
                data: ev.data,
            },
        }
    }
}

struct InEvents {
    list: Vec<ClapEvent>,
}

unsafe extern "C" fn in_events_size(list: *const clap_input_events) -> u32 {
    let ev = unsafe { &*((*list).ctx as *const InEvents) };
    ev.list.len() as u32
}

unsafe extern "C" fn in_events_get(
    list: *const clap_input_events,
    index: u32,
) -> *const clap_event_header {
    let ev = unsafe { &*((*list).ctx as *const InEvents) };
    match ev.list.get(index as usize) {
        Some(e) => e as *const ClapEvent as *const clap_event_header,
        None => ptr::null(),
    }
}

unsafe extern "C" fn out_events_try_push(
    _list: *const clap_output_events,
    _ev: *const clap_event_header,
) -> bool {
    // Stage 1 ignores what the plugin sends back (parameter changes, note ends).
    true
}

/// One audio port's buffers. The channel vectors are allocated once and never
/// resized, so the raw pointers into them stay valid when this struct moves.
struct PortBuffers {
    channels: Vec<Vec<f32>>,
    ptrs: Vec<*mut f32>,
}

impl PortBuffers {
    fn new(channels: u32, frames: usize) -> Self {
        let mut channels: Vec<Vec<f32>> = (0..channels).map(|_| vec![0.0; frames]).collect();
        let ptrs = channels.iter_mut().map(|c| c.as_mut_ptr()).collect();
        Self { channels, ptrs }
    }

    fn clap_buffer(&mut self) -> clap_audio_buffer {
        clap_audio_buffer {
            data32: self.ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: self.ptrs.len() as u32,
            latency: 0,
            constant_mask: 0,
        }
    }
}

pub struct ClapProcessor {
    plugin: *const clap_plugin,
    name: String,
    started: bool,
    failed: bool,
    processing: Arc<AtomicBool>,
    max_frames: usize,
    /// Owns the memory `in_bufs` points into.
    _inputs: Vec<PortBuffers>,
    outputs: Vec<PortBuffers>,
    in_bufs: Vec<clap_audio_buffer>,
    out_bufs: Vec<clap_audio_buffer>,
    events: InEvents,
    _lib: Arc<ClapLibrary>,
}

// The plugin pointer is only used on the audio thread, as CLAP requires for
// start/stop/process.
unsafe impl Send for ClapProcessor {}

impl ClapProcessor {
    fn new(
        plugin: *const clap_plugin,
        name: String,
        input_ports: &[u32],
        output_ports: &[u32],
        max_frames: usize,
        processing: Arc<AtomicBool>,
        lib: Arc<ClapLibrary>,
    ) -> Self {
        let mut inputs: Vec<PortBuffers> = input_ports
            .iter()
            .map(|&c| PortBuffers::new(c, max_frames))
            .collect();
        let mut outputs: Vec<PortBuffers> = output_ports
            .iter()
            .map(|&c| PortBuffers::new(c, max_frames))
            .collect();
        let in_bufs = inputs
            .iter_mut()
            .map(|p| {
                let mut b = p.clap_buffer();
                // inputs stay silent for an instrument
                b.constant_mask = u64::MAX;
                b
            })
            .collect();
        let out_bufs = outputs.iter_mut().map(|p| p.clap_buffer()).collect();
        Self {
            plugin,
            name,
            started: false,
            failed: false,
            processing,
            max_frames,
            _inputs: inputs,
            outputs,
            in_bufs,
            out_bufs,
            events: InEvents {
                list: Vec::with_capacity(PLUGIN_EVENT_CAPACITY),
            },
            _lib: lib,
        }
    }

    fn transport(info: &BlockInfo) -> clap_event_transport {
        let beats = |b: f64| (b * CLAP_BEATTIME_FACTOR as f64).round() as i64;
        let secs = |s: f64| (s * CLAP_SECTIME_FACTOR as f64).round() as i64;
        let mut flags = CLAP_TRANSPORT_HAS_TEMPO
            | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
            | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
            | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
            | CLAP_TRANSPORT_IS_LOOP_ACTIVE;
        if info.playing {
            flags |= CLAP_TRANSPORT_IS_PLAYING;
        }
        clap_event_transport {
            header: clap_event_header {
                size: std::mem::size_of::<clap_event_transport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags,
            song_pos_beats: beats(info.song_pos_beats),
            song_pos_seconds: secs(info.song_pos_seconds),
            tempo: info.tempo,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: beats(info.loop_end_beats),
            loop_start_seconds: 0,
            loop_end_seconds: secs(info.loop_end_beats * 60.0 / info.tempo),
            bar_start: beats(info.bar_start_beats),
            bar_number: info.bar_number,
            tsig_num: info.beats_per_bar,
            tsig_denom: 4,
        }
    }
}

impl Node for ClapProcessor {
    fn name(&self) -> &str {
        &self.name
    }

    fn process(
        &mut self,
        info: &BlockInfo,
        events: &[MidiEvent],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        mark_thread(ROLE_AUDIO);
        let n = info
            .frames
            .min(self.max_frames)
            .min(out_l.len())
            .min(out_r.len());
        if self.failed || n == 0 {
            return;
        }
        if !self.started {
            let ok = match unsafe { (*self.plugin).start_processing } {
                Some(start) => unsafe { start(self.plugin) },
                None => true,
            };
            if !ok {
                // leave the outputs silent from now on
                self.failed = true;
                return;
            }
            self.started = true;
            self.processing.store(true, Ordering::Release);
        }

        self.events.list.clear();
        for ev in events {
            if self.events.list.len() == self.events.list.capacity() {
                break;
            }
            self.events.list.push(to_clap_event(ev));
        }

        for b in &mut self.out_bufs {
            b.constant_mask = 0;
        }
        let transport = Self::transport(info);
        let in_events = clap_input_events {
            ctx: &mut self.events as *mut InEvents as *mut c_void,
            size: Some(in_events_size),
            get: Some(in_events_get),
        };
        let out_events = clap_output_events {
            ctx: ptr::null_mut(),
            try_push: Some(out_events_try_push),
        };
        let process = clap_process {
            steady_time: info.steady_time as i64,
            frames_count: n as u32,
            transport: &transport,
            audio_inputs: if self.in_bufs.is_empty() {
                ptr::null()
            } else {
                self.in_bufs.as_ptr()
            },
            audio_outputs: self.out_bufs.as_mut_ptr(),
            audio_inputs_count: self.in_bufs.len() as u32,
            audio_outputs_count: self.out_bufs.len() as u32,
            in_events: &in_events,
            out_events: &out_events,
        };
        let status = match unsafe { (*self.plugin).process } {
            Some(f) => unsafe { f(self.plugin, &process) },
            None => CLAP_PROCESS_ERROR,
        };
        if status == CLAP_PROCESS_ERROR {
            return; // outputs stay zeroed
        }

        let main = &self.outputs[0].channels;
        out_l[..n].copy_from_slice(&main[0][..n]);
        let right = if main.len() > 1 { &main[1] } else { &main[0] };
        out_r[..n].copy_from_slice(&right[..n]);
    }

    fn shutdown(&mut self) {
        mark_thread(ROLE_AUDIO);
        if self.started {
            if let Some(stop) = unsafe { (*self.plugin).stop_processing } {
                unsafe { stop(self.plugin) };
            }
            self.started = false;
            self.processing.store(false, Ordering::Release);
        }
    }
}
