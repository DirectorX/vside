//! Static type inference for completion receivers (`clip.`, `core.std.`, ...).

use super::*;

pub(super) fn visible_bindings<'tree>(
    root: Node<'tree>,
    caret: Node<'tree>,
    start: usize,
) -> Vec<Node<'tree>> {
    let mut scopes = Vec::new();
    let mut ancestor = Some(caret);
    while let Some(node) = ancestor {
        if node.kind() == "function_definition"
            && let Some(body) = node.child_by_field_name("body")
            && body.start_byte() <= start
            && caret.end_byte() <= body.end_byte()
        {
            scopes.push(body);
        }
        ancestor = node.parent();
    }
    scopes.push(root);
    let mut visible = Vec::new();
    for scope in scopes {
        let mut bindings = Vec::new();
        let mut nodes = vec![scope];
        while let Some(node) = nodes.pop() {
            if node.start_byte() >= start {
                continue;
            }
            match node.kind() {
                "class_definition" | "function_definition" | "lambda" => continue,
                "import_statement" | "import_from_statement" if node.end_byte() <= start => {
                    let mut cursor = node.walk();
                    bindings.extend(node.children_by_field_name("name", &mut cursor).filter_map(
                        |name| {
                            if name.kind() == "aliased_import" {
                                name.child_by_field_name("alias")
                            } else {
                                name.named_child(0)
                            }
                        },
                    ));
                }
                "as_pattern"
                    if node.end_byte() <= start
                        && node
                            .parent()
                            .is_some_and(|parent| parent.kind() == "with_item") =>
                {
                    if let Some(alias) = node
                        .child_by_field_name("alias")
                        .and_then(|alias| alias.named_child(0))
                        && alias.kind() == "identifier"
                    {
                        bindings.push(alias);
                    }
                }
                "assignment" | "augmented_assignment" if node.end_byte() <= start => {
                    if let Some(target) = node.child_by_field_name("left") {
                        collect_targets(target, &mut bindings);
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            nodes.extend(node.named_children(&mut cursor));
        }
        bindings.sort_unstable_by_key(|node| std::cmp::Reverse(node.start_byte()));
        visible.extend(bindings);
    }
    visible
}

#[derive(Clone, Copy)]
pub(in crate::editor) enum Receiver {
    Module,
    Core,
    VideoNode,
    AudioNode,
    Object(usize),
}

pub(super) fn receiver_type(
    name: &str,
    source: &str,
    root: Node<'_>,
    at: Node<'_>,
    before: usize,
    nodes: &VideoNodeCatalog,
    depth: usize,
) -> Option<Receiver> {
    if depth == 0 {
        return None;
    }
    let observed = || {
        let mut scope = Some(at);
        while let Some(node) = scope {
            if matches!(
                node.kind(),
                "class_definition" | "function_definition" | "lambda"
            ) {
                return None;
            }
            scope = node.parent();
        }
        match nodes.observed.get(name)?.as_str() {
            "VideoNode" => Some(Receiver::VideoNode),
            "AudioNode" => Some(Receiver::AudioNode),
            kind => object_type(kind, nodes),
        }
    };
    let Some(binding) = visible_bindings(root, at, before)
        .into_iter()
        .find(|node| &source[node.byte_range()] == name)
    else {
        return (name == "core").then_some(Receiver::Core);
    };
    let parent = binding.parent()?;
    if let Some(import) = parent.parent()
        && import.kind() == "import_from_statement"
    {
        let module = import.child_by_field_name("module_name")?;
        let name = if parent.kind() == "aliased_import" {
            parent.child_by_field_name("name")?
        } else {
            parent
        };
        return (&source[module.byte_range()] == "vapoursynth"
            && &source[name.byte_range()] == "core")
            .then_some(Receiver::Core);
    }
    match parent.kind() {
        "aliased_import" => (source[parent.child_by_field_name("name")?.byte_range()]
            == *"vapoursynth")
            .then_some(Receiver::Module),
        "dotted_name" if parent.parent()?.kind() == "import_statement" => {
            (source[parent.byte_range()] == *"vapoursynth").then_some(Receiver::Module)
        }
        "as_pattern_target" => {
            let pattern = parent.parent()?;
            if pattern.parent()?.kind() != "with_item" {
                return None;
            }
            expression_type(pattern.named_child(0)?, source, root, nodes, depth - 1)
        }
        "assignment" if parent.child_by_field_name("left") == Some(binding) => {
            let rhs = parent.child_by_field_name("right")?;
            expression_type(rhs, source, root, nodes, depth - 1).or_else(|| {
                let inferred = observed()?;
                let last = visible_bindings(root, root, source.len())
                    .into_iter()
                    .find(|node| &source[node.byte_range()] == name)?;
                (last == binding).then_some(inferred)
            })
        }
        _ => None,
    }
}

pub(super) fn expression_type(
    expr: Node<'_>,
    source: &str,
    root: Node<'_>,
    runtime: &VideoNodeCatalog,
    depth: usize,
) -> Option<Receiver> {
    if depth == 0 {
        return None;
    }
    let infer = |node| expression_type(node, source, root, runtime, depth - 1);
    match expr.kind() {
        "identifier" => receiver_type(
            &source[expr.byte_range()],
            source,
            root,
            expr,
            expr.start_byte(),
            runtime,
            depth - 1,
        ),
        "attribute" => {
            let name = &source[expr.child_by_field_name("attribute")?.byte_range()];
            let receiver = infer(expr.child_by_field_name("object")?)?;
            attribute_type(receiver, name, runtime)
        }
        "parenthesized_expression" => infer(expr.named_child(0)?),
        "subscript" => match infer(expr.child_by_field_name("value")?)? {
            node @ (Receiver::VideoNode | Receiver::AudioNode) => Some(node),
            _ => None,
        },
        "call" => {
            let function = expr.child_by_field_name("function")?;
            if let Some((receiver, method)) = function
                .child_by_field_name("object")
                .and_then(infer)
                .zip(function.child_by_field_name("attribute"))
                && let Some(result) = method_result(receiver, &source[method.byte_range()], runtime)
            {
                return Some(result);
            }
            let (namespace, filter, bound) =
                filter_expression(function, source, root, runtime, depth - 1)?;
            let key = format!("core.{namespace}.{filter}");
            let info = runtime.filter_info.get(&key);
            if match bound {
                Some(Receiver::VideoNode) => !info.is_some_and(|info| info.accepts_video_receiver),
                Some(Receiver::AudioNode) => !info.is_some_and(|info| info.accepts_audio_receiver),
                _ => false,
            } {
                return None;
            }
            if runtime.filters.contains(&key) {
                return Some(Receiver::VideoNode);
            }
            let returns = info?.returns.trim_end_matches(';');
            let (_, kind, _) = raw_parameters(returns).next()?;
            (!returns.contains(';') && kind == "anode").then_some(Receiver::AudioNode)
        }
        _ => None,
    }
}

fn object_type(name: &str, runtime: &VideoNodeCatalog) -> Option<Receiver> {
    runtime
        .objects
        .iter()
        .position(|object| object.name == name)
        .map(Receiver::Object)
}

// VapourSynth's Python extension doesn't annotate every descriptor or method.
// Follow documented type relationships only when the installed class and
// member both exist. Member names and call signatures still come from runtime.
fn attribute_type(receiver: Receiver, name: &str, runtime: &VideoNodeCatalog) -> Option<Receiver> {
    match receiver {
        Receiver::Module if name == "core" => Some(Receiver::Core),
        Receiver::Module => object_type(name, runtime),
        Receiver::VideoNode if name == "format" && runtime.members.contains_key(name) => {
            object_type("VideoFormat", runtime)
        }
        Receiver::Object(index) => {
            let object = runtime.objects.get(index)?;
            if !object.members.contains_key(name) {
                return None;
            }
            let kind = match (object.name.as_str(), name) {
                ("VideoFrame", "format") => "VideoFormat",
                ("VideoFrame" | "AudioFrame", "props") => "FrameProps",
                _ => return None,
            };
            object_type(kind, runtime)
        }
        _ => None,
    }
}

fn method_result(receiver: Receiver, name: &str, runtime: &VideoNodeCatalog) -> Option<Receiver> {
    let kind = match (receiver, name) {
        (Receiver::VideoNode, "get_frame") if runtime.members.get(name) == Some(&true) => {
            "VideoFrame"
        }
        (Receiver::AudioNode, "get_frame") if runtime.audio_members.get(name) == Some(&true) => {
            "AudioFrame"
        }
        (Receiver::Core, "query_video_format" | "get_video_format")
            if runtime.core_members.get(name) == Some(&true) =>
        {
            "VideoFormat"
        }
        (Receiver::Object(index), "copy" | "replace") => {
            let object = runtime.objects.get(index)?;
            match (object.name.as_str(), name) {
                ("VideoFrame" | "AudioFrame", "copy") | ("VideoFormat", "replace")
                    if object.members.get(name) == Some(&true) =>
                {
                    object.name.as_str()
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    object_type(kind, runtime)
}

fn filter_expression<'a>(
    function: Node<'_>,
    source: &'a str,
    root: Node<'_>,
    runtime: &VideoNodeCatalog,
    depth: usize,
) -> Option<(&'a str, &'a str, Option<Receiver>)> {
    let filter = function.child_by_field_name("attribute")?;
    let plugin = function.child_by_field_name("object")?;
    let namespace = plugin.child_by_field_name("attribute")?;
    let receiver = plugin.child_by_field_name("object")?;
    let bound = match expression_type(receiver, source, root, runtime, depth)? {
        Receiver::Core => None,
        node @ (Receiver::VideoNode | Receiver::AudioNode) => Some(node),
        Receiver::Module | Receiver::Object(_) => return None,
    };
    Some((
        &source[namespace.byte_range()],
        &source[filter.byte_range()],
        bound,
    ))
}

pub(in crate::editor) fn bound_filter<'a>(
    function: Node<'_>,
    source: &'a str,
    root: Node<'_>,
    runtime: &VideoNodeCatalog,
) -> Option<(&'a str, &'a str, Receiver)> {
    let (ns, filter, bound) = filter_expression(function, source, root, runtime, 32)?;
    Some((ns, filter, bound?))
}

pub(in crate::editor) fn without_receiver(raw: &str, receiver: Receiver) -> Option<&str> {
    let (first, rest) = raw.split_once(';').unwrap_or((raw, ""));
    let kind = first.split(':').nth(1)?;
    match receiver {
        Receiver::VideoNode if matches!(kind, "vnode" | "vnode[]") => Some(rest),
        Receiver::AudioNode if matches!(kind, "anode" | "anode[]") => Some(rest),
        _ => None,
    }
}

pub(in crate::editor) fn filter_path<'a>(
    member: &'a str,
    source: &str,
    root: Node<'_>,
    at: Node<'_>,
) -> Option<(&'a str, &'a str)> {
    let (receiver, filter) = member.rsplit_once('.')?;
    let (receiver, namespace) = receiver.rsplit_once('.')?;
    if [namespace, filter]
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(identifier_byte))
    {
        return None;
    }
    let nodes = VideoNodeCatalog::default();
    let resolve = |name| receiver_type(name, source, root, at, at.start_byte(), &nodes, 12);
    let is_core = if let Some(module) = receiver.strip_suffix(".core") {
        matches!(resolve(module), Some(Receiver::Module))
    } else {
        matches!(resolve(receiver), Some(Receiver::Core))
    };
    is_core.then_some((namespace, filter))
}

pub(in crate::editor) fn method_path<'a>(
    member: &str,
    source: &str,
    root: Node<'_>,
    at: Node<'_>,
    runtime: &'a VideoNodeCatalog,
) -> Option<&'a [crate::services::vapoursynth::MethodParameter]> {
    let (_, method) = member.rsplit_once('.')?;
    let methods =
        match expression_type(at.child_by_field_name("object")?, source, root, runtime, 32)? {
            Receiver::VideoNode => &runtime.methods,
            Receiver::AudioNode => &runtime.audio_methods,
            Receiver::Module => &runtime.module_methods,
            Receiver::Core => &runtime.core_methods,
            Receiver::Object(index) => &runtime.objects.get(index)?.methods,
        };
    Some(methods.get(method)?.as_slice())
}

fn collect_targets<'tree>(target: Node<'tree>, bindings: &mut Vec<Node<'tree>>) {
    let mut nodes = vec![target];
    while let Some(node) = nodes.pop() {
        match node.kind() {
            "identifier" => bindings.push(node),
            "pattern_list" | "tuple_pattern" | "list_pattern" | "list_splat_pattern" => {
                let mut cursor = node.walk();
                nodes.extend(node.named_children(&mut cursor));
            }
            _ => {}
        }
    }
}
