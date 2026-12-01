//! Startup probe of the installed VapourSynth module and plugins, used for
//! completion and signature help without evaluating a user script.

use super::EVALUATION;
use anyhow::{Context, Result, anyhow, ensure};
use vapoursynth::prelude::*;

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
