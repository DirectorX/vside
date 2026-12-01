use crate::video::{
    ColorOverrides, ColorTag, DisplayMode, DisplayTarget, Presentation, SignalRange, VideoFrame,
    present,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::sync::Arc;

#[cfg(test)]
mod bootstrap_tests;
mod color;
mod enhancement;
#[cfg(test)]
mod override_tests;
use async_channel::{Receiver, Sender};
use std::{
    path::PathBuf,
    sync::{Mutex, mpsc},
};
use vapoursynth::prelude::*;

// The snapshot bootstrap temporarily changes process CWD during evaluation.
// Serialize evaluation across preview windows; all app file paths are absolute.
static EVALUATION: Mutex<()> = Mutex::new(());

pub(crate) type FilterCatalog =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

#[derive(Clone, Default)]
pub(crate) struct RuntimeFilterInfo {
    pub returns: String,
    pub accepts_video_receiver: bool,
    pub accepts_audio_receiver: bool,
    pub doc: Option<String>,
}

#[derive(Clone, Default)]
pub(crate) struct VideoNodeCatalog {
    pub methods: std::collections::HashMap<String, Vec<MethodParameter>>,
    pub audio_methods: std::collections::HashMap<String, Vec<MethodParameter>>,
    pub audio_members: std::collections::BTreeMap<String, bool>,
    pub filter_info: std::collections::HashMap<String, RuntimeFilterInfo>,
    pub module_members: MemberMap,
    pub module_methods: MethodMap,
    pub core_members: MemberMap,
    pub core_methods: MethodMap,
    pub objects: Vec<InspectableObject>,
    pub observed: std::collections::HashMap<String, String>,
    pub members: std::collections::BTreeMap<String, bool>,
    pub filters: std::collections::HashSet<String>,
}

#[derive(Clone)]
pub(crate) struct InspectableObject {
    pub name: String,
    pub members: MemberMap,
    pub methods: MethodMap,
}

// Python inspect metadata: name, parameter kind, and optional runtime-formatted default.
pub(crate) type MethodParameter = (String, String, Option<String>);
type MemberMap = std::collections::BTreeMap<String, bool>;
type MethodMap = std::collections::HashMap<String, Vec<MethodParameter>>;
type ObjectProbe = (String, MemberMap, MethodMap);

/// Keyed probe result. Several fields share a type, so names (not positions)
/// keep the Python producer and this consumer from silently swapping them.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeCatalog {
    plugins: FilterCatalog,
    module_members: MemberMap,
    module_methods: MethodMap,
    video_members: MemberMap,
    video_methods: MethodMap,
    video_filters: std::collections::HashSet<String>,
    audio_members: MemberMap,
    audio_methods: MethodMap,
    filter_info: std::collections::HashMap<String, ProbeFilterInfo>,
    core_members: MemberMap,
    core_methods: MethodMap,
    objects: Vec<ObjectProbe>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeFilterInfo {
    returns: String,
    doc: String,
    accepts_video_receiver: bool,
    accepts_audio_receiver: bool,
}

pub(crate) fn discover_filters() -> Result<(FilterCatalog, VideoNodeCatalog)> {
    let _guard = EVALUATION
        .lock()
        .map_err(|_| anyhow!("VSScript evaluation lock failed"))?;
    let api = API::get().context("VapourSynth/VSScript unavailable")?;
    let mut env = Environment::new()?;
    env.eval_script(
        r#"
import enum as _enum
import inspect as _inspect
import json as _json
import vapoursynth as _vs
_plugins = [(p.namespace, list(p.functions())) for p in _vs.core.plugins()]
def _members(cls):
    return {name: callable(getattr(cls, name)) for name in dir(cls) if not name.startswith('_')}
def _methods(cls):
    result = {}
    for name, method in _members(cls).items():
        if not method:
            continue
        try:
            params = list(_inspect.signature(getattr(cls, name)).parameters.values())
            if params and params[0].name in ('self', 'cls'):
                params = params[1:]
            result[name] = [(p.name, p.kind.name, None if p.default is p.empty else repr(p.default)[:256])
                            for p in params]
        except (TypeError, ValueError):
            pass
    return result
_vside_catalog = _json.dumps({
    'plugins': {ns: {f.name: f.signature for f in funcs} for ns, funcs in _plugins},
    'module_members': {name: callable(getattr(_vs, name)) for name in dir(_vs) if not name.startswith('_')},
    'module_methods': _methods(_vs),
    'video_members': {name: callable(getattr(_vs.VideoNode, name))
                      for name in dir(_vs.VideoNode) if not name.startswith('_')},
    'video_methods': _methods(_vs.VideoNode),
    'video_filters': [f'core.{ns}.{f.name}' for ns, funcs in _plugins for f in funcs
                      if f.return_signature.rstrip(';').split(':')[1:2] == ['vnode']
                      and ';' not in f.return_signature.rstrip(';')],
    'audio_members': _members(_vs.AudioNode),
    'audio_methods': _methods(_vs.AudioNode),
    'filter_info': {f'core.{ns}.{f.name}': {
        'returns': f.return_signature,
        'doc': (_inspect.getdoc(f) or '')[:2048],
        'accepts_video_receiver': f.signature.split(';', 1)[0].split(':')[1:2] in (['vnode'], ['vnode[]']),
        'accepts_audio_receiver': f.signature.split(';', 1)[0].split(':')[1:2] in (['anode'], ['anode[]']),
    } for ns, funcs in _plugins for f in funcs},
    'core_members': _members(_vs.Core),
    'core_methods': _methods(_vs.Core),
    'objects': [(name, _members(cls), _methods(cls))
                for name, cls in vars(_vs).items() if name in ('VideoFrame', 'AudioFrame', 'VideoFormat', 'FrameProps')
                and isinstance(cls, type)]
               + [(name, {member: False for member in cls.__members__}, {})
                  for name, cls in vars(_vs).items() if not name.startswith('_') and isinstance(cls, _enum.EnumMeta)],
}).encode('utf-8')
"#,
    )?;
    let mut variables = OwnedMap::new(api);
    env.get_variable("_vside_catalog", &mut variables)?;
    let bytes = variables.get_data("_vside_catalog")?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        "VapourSynth catalog exceeds size limit"
    );
    let catalog: ProbeCatalog =
        serde_json::from_slice(bytes).context("Malformed VapourSynth catalog")?;
    let filter_info = catalog
        .filter_info
        .into_iter()
        .map(|(name, info)| {
            (
                name,
                RuntimeFilterInfo {
                    returns: info.returns,
                    accepts_video_receiver: info.accepts_video_receiver,
                    accepts_audio_receiver: info.accepts_audio_receiver,
                    doc: (!info.doc.is_empty()).then_some(info.doc),
                },
            )
        })
        .collect();
    Ok((
        catalog.plugins,
        VideoNodeCatalog {
            methods: catalog.video_methods,
            audio_methods: catalog.audio_methods,
            audio_members: catalog.audio_members,
            filter_info,
            module_members: catalog.module_members,
            module_methods: catalog.module_methods,
            core_members: catalog.core_members,
            core_methods: catalog.core_methods,
            objects: catalog
                .objects
                .into_iter()
                .map(|(name, members, methods)| InspectableObject {
                    name,
                    members,
                    methods,
                })
                .collect(),
            members: catalog.video_members,
            filters: catalog.video_filters,
            ..Default::default()
        },
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptSnapshot {
    pub source: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub index: i32,
    pub width: usize,
    pub height: usize,
    pub frames: usize,
    pub fps_num: u64,
    pub fps_den: u64,
    pub format: String,
}

impl OutputInfo {
    pub fn fps(&self) -> f64 {
        if self.fps_den == 0 {
            24.
        } else {
            self.fps_num as f64 / self.fps_den as f64
        }
    }
}

pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub crop_alignment: (u32, u32),
    pub rgba: Vec<u8>,
    pub precision: Arc<VideoFrame>,
    pub presentation: Presentation,
    pub properties: String,
}

/// Owned float decode result. No borrowed VSScript/core state leaves its worker.
/// Presentation can run independently without fetching or evaluating again.
pub(crate) struct SourceFrame {
    pub width: u32,
    pub height: u32,
    pub crop_alignment: (u32, u32),
    pub precision: Arc<VideoFrame>,
    pub properties: String,
}
impl SourceFrame {
    pub(crate) fn present(self, mode: DisplayMode) -> Result<PreviewFrame> {
        ensure!(
            self.precision.dimensions() == (self.width, self.height),
            "Mismatched source frame dimensions"
        );
        let displayed = present(&self.precision, mode, DisplayTarget::platform())?;
        Ok(PreviewFrame {
            width: self.width,
            height: self.height,
            crop_alignment: self.crop_alignment,
            rgba: displayed.rgba,
            precision: self.precision,
            presentation: displayed.presentation,
            properties: self.properties,
        })
    }
}
enum FrameReply {
    Presented {
        mode: DisplayMode,
        reply: Sender<Result<PreviewFrame>>,
    },
    Source {
        mode: DisplayMode,
        reply: Sender<Result<SourceFrame>>,
    },
}
impl FrameReply {
    fn is_closed(&self) -> bool {
        match self {
            Self::Presented { reply, .. } => reply.is_closed(),
            Self::Source { reply, .. } => reply.is_closed(),
        }
    }
}
struct FrameRequest {
    overrides: ColorOverrides,
    output: i32,
    frame: usize,
    reply: FrameReply,
}

#[derive(Debug)]
pub(crate) struct PreviewCompletionFacts {
    pub bindings: std::collections::HashMap<String, String>,
    pub plugins:
        std::collections::HashMap<String, std::collections::HashMap<String, (String, String)>>,
}

fn preview_completion_facts(environment: &mut Environment) -> Result<PreviewCompletionFacts> {
    let _guard = EVALUATION
        .lock()
        .map_err(|_| anyhow!("VSScript evaluation lock failed"))?;
    let probe = r#"
import json
import vapoursynth as vs
classes = {getattr(vs, name): name for name in ('VideoNode', 'AudioNode', 'VideoFrame', 'AudioFrame', 'VideoFormat', 'FrameProps') if hasattr(vs, name)}
def observed():
    return {name: classes[type(value)] for name, value in list(script.items())
            if isinstance(name, str) and not name.startswith('__vside_') and len(name) <= 256
            and any(type(value) is cls for cls in classes)}
plugins = {p.namespace: {f.name: [f.signature, f.return_signature] for f in p.functions()} for p in vs.core.plugins()}
result.append(json.dumps([observed(), plugins]).encode('utf-8'))
"#;
    // Run the probe in a separate namespace; avoid calling script globals
    // named `exec` or `globals`. Do not overwrite an existing payload name.
    environment.eval_script(&format!(r#"
import builtins as __vside_completion_builtins
try:
    if '__vside_completion_data' in __vside_completion_builtins.globals():
        raise __vside_completion_builtins.RuntimeError('Reserved completion name is in use')
    __vside_completion_data = (lambda builtin, scope: (builtin.exec({}, scope), scope['result'][0])[1])(
        __vside_completion_builtins, {{'script': __vside_completion_builtins.globals(), 'result': []}})
finally:
    del __vside_completion_builtins
"#, serde_json::to_string(probe)?))?;
    let mut variables = OwnedMap::new(API::get().context("VapourSynth API unavailable")?);
    let result = environment.get_variable("__vside_completion_data", &mut variables);
    _ = environment.eval_script("del __vside_completion_data");
    result?;
    let bytes = variables.get_data("__vside_completion_data")?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        "Preview completion metadata exceeds size limit"
    );
    let (bindings, plugins) = serde_json::from_slice(bytes)?;
    Ok(PreviewCompletionFacts { bindings, plugins })
}

/// A snapshot's script/core live on one dedicated worker. Dropping the last
/// handle closes the queue; the worker releases the environment after its work.
#[derive(Clone)]
pub struct RuntimeSession {
    requests: mpsc::Sender<FrameRequest>,
    pub(crate) completion: Option<std::sync::Arc<PreviewCompletionFacts>>,
}

impl RuntimeSession {
    #[cfg(test)]
    pub(crate) fn disconnected() -> Self {
        let (requests, _) = mpsc::channel();
        Self {
            requests,
            completion: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn observed_lifetime() -> (Self, impl Fn() -> bool) {
        let (requests, receiver) = mpsc::channel::<FrameRequest>();
        (
            Self {
                requests,
                completion: None,
            },
            move || matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected)),
        )
    }

    pub async fn open(snapshot: ScriptSnapshot) -> Result<(Self, Vec<OutputInfo>)> {
        let (requests, receiver) = mpsc::channel::<FrameRequest>();
        let (ready, result) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("vside-vsscript".into())
            .spawn(move || {
                let environment = evaluate(&snapshot, || ready.is_closed());
                match environment {
                    Ok((mut environment, outputs)) => {
                        let completion = if ready.is_closed() {
                            return;
                        } else {
                            preview_completion_facts(&mut environment)
                                .ok()
                                .map(std::sync::Arc::new)
                        };
                        if ready.send_blocking(Ok((outputs, completion))).is_err() {
                            return;
                        }
                        // Remember only the interpretation requirement per output,
                        // never RPU/mapping/DM data. Missing RPU after detection
                        // must fail, not silently become a different SDR/HDR view.
                        // Likewise, paired transport cannot disappear on a MEL
                        // scene and silently select the unpaired float grid.
                        let mut dovi_outputs = std::collections::HashSet::new();
                        let mut paired_outputs = std::collections::HashSet::new();
                        while let Ok(request) = receiver.recv() {
                            if request.reply.is_closed() {
                                continue;
                            }
                            let mode = match &request.reply {
                                FrameReply::Presented { mode, .. }
                                | FrameReply::Source { mode, .. } => *mode,
                            };
                            let decode_mode = if mode == DisplayMode::Auto
                                && dovi_outputs.contains(&request.output)
                            {
                                DisplayMode::DoviCore
                            } else {
                                mode
                            };
                            let require_enhancement = paired_outputs.contains(&request.output);
                            let source = decode_frame_observed(
                                (&environment, Some(&snapshot)),
                                request.output,
                                request.frame,
                                decode_mode,
                                request.overrides,
                                require_enhancement,
                                |paired| {
                                    dovi_outputs.insert(request.output);
                                    if paired {
                                        paired_outputs.insert(request.output);
                                    }
                                },
                            );
                            if request.reply.is_closed() {
                                continue;
                            }
                            match request.reply {
                                FrameReply::Presented { mode, reply } => {
                                    _ = reply.send_blocking(source.and_then(|s| s.present(mode)));
                                }
                                FrameReply::Source { reply, .. } => {
                                    _ = reply.send_blocking(source);
                                }
                            }
                        }
                    }
                    Err(error) => {
                        _ = ready.send_blocking(Err(error));
                    }
                }
            })?;
        let (outputs, completion) = receive(result).await?;
        Ok((
            Self {
                requests,
                completion,
            },
            outputs,
        ))
    }

    pub(crate) async fn frame_with_overrides(
        &self,
        output: i32,
        frame: usize,
        mode: DisplayMode,
        overrides: ColorOverrides,
    ) -> Result<PreviewFrame> {
        if overrides.is_default() {
            return self.frame(output, frame, mode).await;
        }
        let (reply, result) = async_channel::bounded(1);
        self.requests
            .send(FrameRequest {
                output,
                frame,
                overrides,
                reply: FrameReply::Presented { mode, reply },
            })
            .map_err(|_| anyhow!("VapourSynth worker stopped"))?;
        receive(result).await
    }
    pub(crate) async fn source_frame_with_overrides(
        &self,
        output: i32,
        frame: usize,
        mode: DisplayMode,
        overrides: ColorOverrides,
    ) -> Result<SourceFrame> {
        if overrides.is_default() {
            return self.source_frame(output, frame, mode).await;
        }
        let (reply, result) = async_channel::bounded(1);
        self.requests
            .send(FrameRequest {
                output,
                frame,
                overrides,
                reply: FrameReply::Source { mode, reply },
            })
            .map_err(|_| anyhow!("VapourSynth worker stopped"))?;
        receive(result).await
    }
    pub async fn frame(
        &self,
        output: i32,
        frame: usize,
        mode: DisplayMode,
    ) -> Result<PreviewFrame> {
        let (reply, result) = async_channel::bounded(1);
        self.requests
            .send(FrameRequest {
                output,
                frame,
                overrides: ColorOverrides::default(),
                reply: FrameReply::Presented { mode, reply },
            })
            .map_err(|_| anyhow!("VapourSynth worker stopped"))?;
        receive(result).await
    }
    pub(crate) async fn source_frame(
        &self,
        output: i32,
        frame: usize,
        mode: DisplayMode,
    ) -> Result<SourceFrame> {
        let (reply, result) = async_channel::bounded(1);
        self.requests
            .send(FrameRequest {
                output,
                frame,
                overrides: ColorOverrides::default(),
                reply: FrameReply::Source { mode, reply },
            })
            .map_err(|_| anyhow!("VapourSynth worker stopped"))?;
        receive(result).await
    }
}

async fn receive<T>(receiver: Receiver<Result<T>>) -> Result<T> {
    receiver
        .recv()
        .await
        .context("VapourSynth worker stopped")?
}

#[derive(Debug)]
pub(crate) struct ScriptErrorLocation {
    stage: &'static str,
    pub(crate) line: usize,
    pub(crate) snapshot: ScriptSnapshot,
}

impl std::fmt::Display for ScriptErrorLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at line {}", self.stage, self.line)
    }
}

fn traceback_line(traceback: &str, snapshot: &ScriptSnapshot) -> Option<usize> {
    let prefix = format!("File \"{}\", line ", snapshot.path.to_str()?);
    let count = snapshot.source.split('\n').count();
    traceback.lines().rev().find_map(|line| {
        let (number, context) = line
            .trim_start()
            .strip_prefix(&prefix)?
            .split_once(", in ")?;
        let number = number.parse::<usize>().ok()?;
        (!context.is_empty() && (1..=count).contains(&number)).then_some(number)
    })
}

fn locate_script_error(
    error: anyhow::Error,
    stage: &'static str,
    snapshot: Option<&ScriptSnapshot>,
) -> anyhow::Error {
    if let Some(snapshot) = snapshot
        && let Some(line) = traceback_line(&format!("{error:#}"), snapshot)
    {
        error.context(ScriptErrorLocation {
            stage,
            line,
            snapshot: snapshot.clone(),
        })
    } else {
        error.context(stage)
    }
}

fn snapshot_bootstrap(snapshot: &ScriptSnapshot) -> Result<String> {
    let directory = snapshot
        .path
        .parent()
        .context("Script needs an absolute path")?;
    ensure!(directory.is_absolute(), "Script directory must be absolute");
    let directory = serde_json::to_string(&directory.to_string_lossy())?;
    let filename = serde_json::to_string(&snapshot.path.to_string_lossy())?;
    let source = serde_json::to_string(&snapshot.source)?;
    // Locals survive scripts rebinding globals. Always restore process CWD,
    // even after Python exceptions, and remove only our own sys.path entry.
    Ok(format!(
        r#"def __vside_evaluate_snapshot():
    import os
    import sys
    previous = os.getcwd()
    path_entry = {directory}
    globals().pop('__vside_evaluate_snapshot', None)
    try:
        os.chdir(path_entry)
        sys.path.insert(0, path_entry)
        globals()['__file__'] = {filename}
        exec(compile({source}, {filename}, 'exec'), globals())
    finally:
        os.chdir(previous)
        for index, entry in enumerate(sys.path):
            if entry is path_entry:
                del sys.path[index]
                break
__vside_evaluate_snapshot()
"#
    ))
}

fn evaluate(
    snapshot: &ScriptSnapshot,
    cancelled: impl FnOnce() -> bool,
) -> Result<(Environment, Vec<OutputInfo>)> {
    let _guard = EVALUATION
        .lock()
        .map_err(|_| anyhow!("VSScript evaluation lock failed"))?;
    ensure!(!cancelled(), "Preview evaluation cancelled");
    let api = API::get().ok_or_else(|| anyhow!(
        "VapourSynth/VSScript API 4 unavailable for {}. Install a matching VapourSynth runtime and Python module, or set VSSCRIPT_PATH to its shared library. Restart vside after changing the runtime. Current VSSCRIPT_PATH: {}", std::env::consts::ARCH, std::env::var_os("VSSCRIPT_PATH").map(|path| path.to_string_lossy().into_owned()).unwrap_or_else(|| "not set".into())
    ))?;
    // No staging file in the source directory: readable, read-only scripts
    // support preview too. The bootstrap keeps filename/CWD/import semantics.
    let bootstrap = snapshot_bootstrap(snapshot)?;
    let mut environment = Environment::from_script(&bootstrap).map_err(|error| {
        locate_script_error(error.into(), "Script evaluation failed", Some(snapshot))
    })?;
    // Enumerate registered video outputs, including sparse/high output indices.
    environment.eval_script("import vapoursynth as __vside_vs\n__vside_indices = ','.join(str(i) for i, o in __vside_vs.get_outputs().items() if hasattr(o, 'clip') and isinstance(o.clip, __vside_vs.VideoNode))")?;
    let mut variables = OwnedMap::new(api);
    environment.get_variable("__vside_indices", &mut variables)?;
    let indices = std::str::from_utf8(variables.get_data("__vside_indices")?)?;
    let mut outputs = Vec::new();
    for index in indices.split(',').filter(|value| !value.is_empty()) {
        let index = index.parse::<i32>()?;
        let node = environment.get_output(index)?.0;
        let info = node.info();
        let (width, height) = match info.resolution {
            Property::Constant(size) => (size.width, size.height),
            Property::Variable => (0, 0),
        };
        let (fps_num, fps_den) = match info.framerate {
            Property::Constant(fps) => (fps.numerator, fps.denominator),
            Property::Variable => (0, 0),
        };
        outputs.push(OutputInfo {
            index,
            width,
            height,
            frames: info.num_frames,
            fps_num,
            fps_den,
            format: info.format.name().into(),
        });
    }
    outputs.sort_by_key(|output| output.index);
    ensure!(
        !outputs.is_empty(),
        "No video outputs. Add clip.set_output() to the script."
    );
    Ok((environment, outputs))
}

#[cfg(test)]
fn decode_frame(
    environment: &Environment,
    output: i32,
    number: usize,
    mode: DisplayMode,
) -> Result<SourceFrame> {
    decode_frame_observed(
        (environment, None),
        output,
        number,
        mode,
        ColorOverrides::default(),
        false,
        |_| {},
    )
}

fn decode_frame_observed(
    (environment, snapshot): (&Environment, Option<&ScriptSnapshot>),
    output: i32,
    number: usize,
    mode: DisplayMode,
    overrides: ColorOverrides,
    require_enhancement: bool,
    on_dovi: impl FnOnce(bool),
) -> Result<SourceFrame> {
    let node = environment.get_output(output)?.0;
    ensure!(
        number < node.info().num_frames,
        "Frame is outside clip range"
    );
    let original = node
        .get_frame(number)
        .map_err(|error| locate_script_error(error.into(), "Frame evaluation failed", snapshot))?;
    let raw_properties = format_properties(&original);
    let source = color::source_format(&original)?;
    let mut metadata = color::metadata(&original);
    let dovi_detected = metadata.has_dolby_vision_metadata();
    let paired = enhancement::declared(&original);
    if dovi_detected {
        on_dovi(paired);
    }
    ensure!(
        mode == DisplayMode::Diagnostic || !require_enhancement || paired,
        "Paired enhancement contract missing after detection; no float-core fallback until reload"
    );
    ensure!(
        metadata.range_kind() != SignalRange::Conflict
            || (!dovi_detected && mode != DisplayMode::DoviCore && overrides.range.is_some()),
        "Conflicting _Range and _ColorRange properties"
    );
    let width: u32 = original.width(0).try_into()?;
    let height: u32 = original.height(0).try_into()?;
    let count = VideoFrame::pixel_count(width, height)?;
    if mode == DisplayMode::DoviCore || (mode == DisplayMode::Auto && dovi_detected) {
        use crate::video::OriginalCodes;
        OriginalCodes::check_size(width, height, &source)?;
        ensure!(
            matches!(original.props().get_int("_FieldBased"), Ok(0)),
            "DV core requires explicit progressive _FieldBased=0"
        );
        ensure!(
            !metadata.ancillary_truncated,
            "DV metadata capture limit reached; reconstruction refused"
        );
        let location = if source.subsampling == (0, 0) {
            0
        } else {
            original
                .props()
                .get_int("_ChromaLocation")
                .context("DV core requires explicit chroma location")?
                .try_into()
                .context("Invalid chroma location")?
        };
        let enhancement =
            enhancement::capture(&original, width, height, &source, location, output, number)?;
        let mut planes: [Vec<u16>; 3] = std::array::from_fn(|_| Vec::new());
        for (p, plane) in planes.iter_mut().enumerate() {
            let size = original
                .width(p)
                .checked_mul(original.height(p))
                .context("DV plane dimensions overflow")?;
            plane
                .try_reserve_exact(size)
                .context("Allocating original DV codes")?;
            for y in 0..original.height(p) {
                plane.extend_from_slice(original.plane_row::<u16>(p, y));
            }
        }
        let alignment = (1_u32 << source.subsampling.0, 1_u32 << source.subsampling.1);
        let codes = OriginalCodes::new(
            width,
            height,
            planes,
            source,
            metadata,
            location,
            (output, number),
        )?;
        let codes = Arc::new(match enhancement {
            Some(enhancement) => codes.with_enhancement(enhancement)?,
            None => codes,
        });
        let precision = Arc::new(
            codes
                .reconstruct()
                .with_context(|| format!("DV core output {output}, frame {number}"))?,
        );
        return Ok(SourceFrame {
            width,
            height,
            crop_alignment: alignment,
            precision,
            properties: raw_properties,
        });
    }
    // DV detection/reconstruction above always sees original declarations;
    // preview overrides cannot clear a DV cue or authorize a base-layer guess.
    let overrides = if dovi_detected {
        ColorOverrides::default()
    } else {
        overrides
    };
    let original_color = if overrides.is_default() {
        None
    } else {
        Some(metadata.clone())
    };
    if !overrides.is_default() {
        metadata = overrides.apply(&metadata)?;
        ensure!(
            overrides.matrix.is_none_or(|matrix| {
                if source.family == crate::video::SourceFamily::Yuv {
                    matrix != 0
                } else {
                    matrix == 0
                }
            }),
            "Matrix override must match source family (RGB identity or YUV matrix)"
        );
        ensure!(
            overrides.range != Some(0) || source.sample == crate::video::SampleKind::Integer,
            "Limited range override requires integer input"
        );
    }
    let api = API::get().context("VapourSynth API unavailable")?;
    let core = environment.get_core()?;
    let conversion_node = if overrides.is_default() {
        node.clone()
    } else {
        // resize input arguments do NOT override known frame properties.
        // SetFrameProps creates a transient derived node/COW frame; original
        // node, script, frame and captured raw property text remain untouched.
        let std = core
            .get_plugin_by_namespace("std")?
            .context("VapourSynth std plugin unavailable")?;
        let mut props = OwnedMap::new(api);
        props.set_node("clip", &node)?;
        for (key, value) in [
            ("_Transfer", overrides.transfer),
            ("_Primaries", overrides.primaries),
            ("_Matrix", overrides.matrix),
            ("_Range", overrides.range),
        ] {
            if let Some(value) = value {
                props.set_int(key, value)?;
            }
        }
        if let Some(range) = overrides.range {
            props.set_int("_ColorRange", 1 - range)?;
        }
        let result = std.invoke("SetFrameProps", &props)?;
        if let Some(error) = result.error() {
            bail!("Preview interpretation failed: {error}");
        }
        result.get_video_node("clip")?
    };
    let resize = core
        .get_plugin_by_namespace("resize")?
        .context("VapourSynth resize plugin unavailable")?;
    let mut args = OwnedMap::new(api);
    args.set_node("clip", &conversion_node)?;
    args.set_int("format", PresetFormat::RGBS as i64)?;
    args.set_data("range_s", b"full")?;
    // Respect per-frame matrix metadata. Fall back to BT.709 only when absent
    // or unspecified; expose this policy in the preview status/docs.
    if original.format().color_family() == ColorFamily::YUV {
        ensure!(
            metadata.matrix != ColorTag::Value(15),
            "Dolby Vision IPT-PQ-C2 (matrix 15) requires reshaping/color conversion not implemented by this preview; no YCbCr base-layer assumption"
        );
        ensure!(
            metadata.matrix != ColorTag::Invalid,
            "Invalid _Matrix property"
        );
        if metadata.matrix.unspecified() {
            metadata.matrix_assumed_709 = true;
            args.set_data("matrix_in_s", b"709")?;
        }
    }
    let result = resize.invoke("Bicubic", &args)?;
    if let Some(error) = result.error() {
        bail!("Preview RGB conversion failed: {error}");
    }
    let rgb = result.get_video_node("clip")?;
    let frame = rgb
        .get_frame(number)
        .context("Preview RGB conversion failed")?;
    ensure!(
        frame.width(0) == width as usize && frame.height(0) == height as usize,
        "Preview conversion changed dimensions"
    );
    ensure!(
        frame.format().color_family() == ColorFamily::RGB
            && frame.format().sample_type() == SampleType::Float
            && frame.format().bits_per_sample() == 32,
        "Preview conversion did not return float32 RGB"
    );
    let mut rgb = Vec::new();
    rgb.try_reserve_exact(count)
        .context("Allocating float preview")?;
    for y in 0..height as usize {
        let r = frame.plane_row::<f32>(0, y);
        let g = frame.plane_row::<f32>(1, y);
        let b = frame.plane_row::<f32>(2, y);
        append_row(r, g, b, &mut rgb)?;
    }
    let precision = Arc::new(if let Some(original) = original_color {
        VideoFrame::new_interpreted(width, height, rgb, source, metadata, original, overrides)?
    } else {
        VideoFrame::new(width, height, rgb, source, metadata)?
    });
    let properties = raw_properties;
    Ok(SourceFrame {
        width,
        height,
        crop_alignment: (
            1_u32
                .checked_shl(u32::from(original.format().sub_sampling_w()))
                .context("Invalid horizontal subsampling")?,
            1_u32
                .checked_shl(u32::from(original.format().sub_sampling_h()))
                .context("Invalid vertical subsampling")?,
        ),
        precision,
        properties,
    })
}

fn append_row(r: &[f32], g: &[f32], b: &[f32], output: &mut Vec<[f32; 3]>) -> Result<()> {
    ensure!(
        r.len() == g.len() && r.len() == b.len(),
        "Mismatched float RGB plane lengths"
    );
    // Trusted-length slice iterators let Vec initialize each destination once.
    // No temporary zero-filled frame and no uninitialized-memory API required.
    output.extend(r.iter().zip(g).zip(b).map(|((&r, &g), &b)| [r, g, b]));
    Ok(())
}

fn format_data_property(key: &str, value: &[u8]) -> String {
    if crate::video::ColorMetadata::is_dolby_vision_property(key) {
        format!(
            "{} bytes (opaque Dolby Vision metadata; unapplied)",
            value.len()
        )
    } else {
        String::from_utf8_lossy(value).chars().take(200).collect()
    }
}

fn format_properties(frame: &Frame<'_>) -> String {
    let props = frame.props();
    let mut lines = Vec::new();
    for key in props.keys() {
        let value = if let Ok(value) = props.get_int(key) {
            value.to_string()
        } else if let Ok(value) = props.get_float(key) {
            value.to_string()
        } else if let Ok(value) = props.get_data(key) {
            format_data_property(key, value)
        } else {
            "…".into()
        };
        lines.push(format!("{key}: {value}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_fixture() -> SourceFrame {
        use crate::video::{ColorMetadata, SampleKind, SourceFamily, SourceFormat};
        let precision = Arc::new(
            VideoFrame::new(
                2,
                1,
                vec![[1.5, -0.1, 0.25], [0.5, 0.75, 1.]],
                SourceFormat {
                    family: SourceFamily::Rgb,
                    sample: SampleKind::Float,
                    bits: 32,
                    subsampling: (0, 0),
                },
                ColorMetadata::default(),
            )
            .unwrap(),
        );
        SourceFrame {
            width: 2,
            height: 1,
            crop_alignment: (2, 2),
            precision,
            properties: "original source properties".into(),
        }
    }
    #[test]
    fn binary_dv_properties_are_reported_as_unapplied_not_rendered_as_text() {
        let data = [0, 255, 27, 10, 13, 1];
        let text = format_data_property("DolbyVisionRPU", &data);
        assert_eq!(text, "6 bytes (opaque Dolby Vision metadata; unapplied)");
        assert!(!text.chars().any(char::is_control));
        assert_eq!(
            format_data_property("_DurationLabel", b"ordinary"),
            "ordinary"
        );
    }
    #[test]
    fn deferred_presentation_retains_source_identity_and_properties() {
        let source = source_fixture();
        let precision = source.precision.clone();
        let expected = present(&precision, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
        let frame = source.present(DisplayMode::Auto).unwrap();
        assert!(Arc::ptr_eq(&precision, &frame.precision));
        assert_eq!(frame.rgba, expected.rgba);
        assert_eq!(frame.presentation, expected.presentation);
        assert_eq!(frame.crop_alignment, (2, 2));
        assert_eq!(frame.properties, "original source properties");
        assert_eq!(frame.precision.rgb()[0], [1.5, -0.1, 0.25]);
    }
    #[test]
    fn deferred_presentation_rejects_mismatched_dimensions() {
        let mut source = source_fixture();
        source.width = 3;
        assert_eq!(
            source.present(DisplayMode::Auto).err().unwrap().to_string(),
            "Mismatched source frame dimensions"
        );
    }
    #[test]
    fn source_request_uses_one_decode_reply_without_presentation() {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let (requests, receiver) = mpsc::channel::<FrameRequest>();
        let session = RuntimeSession {
            requests,
            completion: None,
        };
        let source = {
            let mut future = std::pin::pin!(session.source_frame(7, 11, DisplayMode::DoviCore));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(future.as_mut().poll(&mut cx).is_pending());
            let request = receiver.try_recv().unwrap();
            assert_eq!((request.output, request.frame), (7, 11));
            let FrameReply::Source { mode, reply } = request.reply else {
                panic!("Unexpected presentation request");
            };
            assert_eq!(mode, DisplayMode::DoviCore);
            assert!(reply.send_blocking(Ok(source_fixture())).is_ok());
            let Poll::Ready(Ok(source)) = future.as_mut().poll(&mut cx) else {
                panic!("Missing source reply");
            };
            source
        };
        assert_eq!(source.precision.dimensions(), (2, 1));
        assert_eq!(source.properties, "original source properties");
        drop(session);
        assert!(receiver.recv().is_err(), "Unexpected second decode request");
    }
    #[test]
    fn cancelling_frame_futures_closes_both_reply_kinds() {
        use std::{
            future::Future,
            task::{Context, Waker},
        };
        for source in [false, true] {
            let (requests, receiver) = mpsc::channel::<FrameRequest>();
            let session = RuntimeSession {
                requests,
                completion: None,
            };
            let request = {
                let mut future = std::pin::pin!(async {
                    if source {
                        session
                            .source_frame(0, 0, DisplayMode::Auto)
                            .await
                            .map(|_| ())
                    } else {
                        session.frame(0, 0, DisplayMode::Auto).await.map(|_| ())
                    }
                });
                let mut cx = Context::from_waker(Waker::noop());
                assert!(future.as_mut().poll(&mut cx).is_pending());
                let request = receiver.try_recv().unwrap();
                assert!(!request.reply.is_closed());
                request
            };
            assert!(
                request.reply.is_closed(),
                "Cancelled requests must skip queued/late presentation work"
            );
        }
    }
    #[gpui_kit::test]
    async fn source_request_reports_disconnected_worker(_cx: &mut gpui_kit::TestAppContext) {
        let result = RuntimeSession::disconnected()
            .source_frame(0, 0, DisplayMode::Auto)
            .await;
        assert_eq!(
            result.err().unwrap().to_string(),
            "VapourSynth worker stopped"
        );
    }
    #[test]
    fn planar_float_rgb_preserves_excursions_and_sub_byte_steps() {
        let mut output = Vec::with_capacity(2);
        append_row(&[1.5, 1. / 1023.], &[-0.1, 0.5], &[0., 0.75], &mut output).unwrap();
        assert_eq!(output, [[1.5, -0.1, 0.], [1. / 1023., 0.5, 0.75]]);
    }

    #[test]
    fn appended_rows_preserve_all_float_bits_and_reject_mismatched_planes() {
        let bits = [
            0, 0x80000000, 1, 0x7f800000, 0xff800000, 0x7fc12345, 0xffc54321,
        ];
        let r = bits.map(f32::from_bits);
        let g = r.map(|v| f32::from_bits(v.to_bits() ^ 0x80000000));
        let b = r;
        let mut output = vec![[0.25; 3]];
        append_row(&r, &g, &b, &mut output).unwrap();
        append_row(&r[..3], &g[..3], &b[..3], &mut output).unwrap();
        for (i, pixel) in output[1..].iter().enumerate() {
            let n = if i < r.len() { i } else { i - r.len() };
            assert_eq!(
                pixel.map(f32::to_bits),
                [r[n].to_bits(), g[n].to_bits(), b[n].to_bits()]
            );
        }
        let before: Vec<_> = output.iter().map(|p| p.map(f32::to_bits)).collect();
        assert!(append_row(&r, &g[..2], &b, &mut output).is_err());
        assert_eq!(
            output
                .iter()
                .map(|p| p.map(f32::to_bits))
                .collect::<Vec<_>>(),
            before
        );
    }
    #[test]
    #[ignore = "requires installed VapourSynth/VSScript"]
    fn script_evaluation_error_exposes_original_line() {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = ScriptSnapshot {
            path: directory.path().join("owner.vpy"),
            source: "def fail():\n    raise RuntimeError('example failure')\nfail()\n".into(),
        };
        let error = evaluate(&snapshot, || false).unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<ScriptErrorLocation>()
                .map(|location| location.line),
            Some(2),
            "{error:#}"
        );
        assert!(format!("{error:#}").contains("example failure"));
    }

    #[test]
    #[ignore = "requires installed VapourSynth/VSScript"]
    fn preview_completion_collects_real_types_without_reexecuting_script() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = ScriptSnapshot {
            path: dir.path().join("completion.vpy"),
            source: "import vapoursynth as vs\ndef make_clip():\n    return vs.core.std.BlankClip()\nclip = make_clip()\nclip.set_output()\nnumber = 42\nexec = None\nglobals = None\n".into(),
        };
        let (mut environment, _) = evaluate(&snapshot, || false).unwrap();
        let facts = super::preview_completion_facts(&mut environment).unwrap();
        assert_eq!(
            facts.bindings.get("clip").map(String::as_str),
            Some("VideoNode")
        );
        assert!(!facts.bindings.contains_key("number"));
        assert!(facts.plugins["std"]["BlankClip"].0.contains("width:int"));
    }

    #[test]
    #[ignore = "requires installed VapourSynth/VSScript"]
    fn deferred_frame_error_exposes_original_line() {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = ScriptSnapshot {
            path: directory.path().join("owner.vpy"),
            source: "import vapoursynth as vs\nclip = vs.core.std.BlankClip(width=4, height=4, length=2)\ndef select(n, f):\n    if n == 1:\n        raise RuntimeError('selector failure')\n    return f\nclip.std.ModifyFrame(clips=clip, selector=select).set_output()\n".into(),
        };
        let (environment, _) = evaluate(&snapshot, || false).unwrap();
        let error = decode_frame_observed(
            (&environment, Some(&snapshot)),
            0,
            1,
            DisplayMode::Auto,
            ColorOverrides::default(),
            false,
            |_| {},
        )
        .err()
        .expect("selector should fail on frame 1");
        let location = error
            .downcast_ref::<ScriptErrorLocation>()
            .unwrap_or_else(|| panic!("{error:#}"));
        assert_eq!(location.line, 5);
        assert_eq!(location.snapshot, snapshot);
        assert!(format!("{error:#}").contains("selector failure"));
    }

    #[test]
    fn traceback_location_uses_innermost_owned_frame_only() {
        let snapshot = ScriptSnapshot {
            path: PathBuf::from("/tmp/own.vpy"),
            source: "first\nsecond\nthird".into(),
        };
        let traceback = "Traceback (most recent call last):\n  File \"/tmp/own.vpy\", line 1, in <module>\n  File \"/tmp/own.vpy\", line 3, in run\n  File \"/tmp/helper.py\", line 5, in fail";
        assert_eq!(traceback_line(traceback, &snapshot), Some(3));
        assert_eq!(
            traceback_line("  File \"/tmp/other/own.vpy\", line 1, in run", &snapshot),
            None
        );
        assert_eq!(
            traceback_line("  File \"/tmp/own.vpy\", line 9, in run", &snapshot),
            None
        );
    }

    #[test]
    fn cancelled_queued_preview_does_not_initialize_runtime_or_write_files() {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = ScriptSnapshot {
            source: "raise Exception('must not execute')".into(),
            path: directory.path().join("test.vpy"),
        };
        let error = evaluate(&snapshot, || true).unwrap_err().to_string();
        assert!(error.contains("cancelled"));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn absent_runtime_returns_actionable_error_without_panicking() {
        if API::get().is_some() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let snapshot = ScriptSnapshot {
            source: String::new(),
            path: directory.path().join("test.vpy"),
        };
        let error = evaluate(&snapshot, || false).unwrap_err().to_string();
        assert!(error.contains("VSSCRIPT_PATH"));
    }

    #[test]
    fn variable_fps_uses_playback_fallback() {
        let info = OutputInfo {
            index: 0,
            width: 0,
            height: 0,
            frames: 1,
            fps_num: 0,
            fps_den: 0,
            format: String::new(),
        };
        assert_eq!(info.fps(), 24.);
    }
}
