#!/usr/bin/env python3
"""Makes wit/gpu.wit from the pinned copy of the upstream wasi:webgpu interface.

Run from the repository root:  python3 wit/upstream/reduce.py

What is kept is upstream's text, word for word. What is left out is listed
below and in the header of the generated file. To move to a newer upstream
revision: replace wasi-webgpu.wit.txt, set REVISION, run this, and read the
difference in gpu.wit.
"""
import re
import sys
from pathlib import Path

REVISION = "6a776bada0b66d3dbf9da304a49ff2947ce4e1f8"
UPSTREAM = "https://github.com/WebAssembly/wasi-webgpu"
PACKAGE = "wasi:webgpu@0.3.0-rc.2"

HERE = Path(__file__).parent

# Whole definitions that are left out, with the reason.
REMOVED_ITEMS = {
    "Adapter requests and information: the plugin is handed a device": [
        "gpu", "gpu-adapter", "gpu-adapter-info", "gpu-request-adapter-options",
        "gpu-power-preference", "gpu-device-descriptor", "gpu-queue-descriptor",
        "gpu-feature-name", "record-option-gpu-size64", "request-device-error",
        "request-device-error-kind", "wgsl-language-features",
    ],
    "Surfaces: the plugin draws into a view the host owns": [
        "gpu-canvas-alpha-mode", "gpu-canvas-configuration",
        "gpu-canvas-configuration-owned", "gpu-canvas-context",
        "gpu-canvas-tone-mapping", "gpu-canvas-tone-mapping-mode",
        "predefined-color-space",
    ],
    "Asynchronous pipeline creation and compilation information": [
        "create-pipeline-error", "create-pipeline-error-kind",
        "gpu-pipeline-error-reason", "gpu-compilation-info",
        "gpu-compilation-message", "gpu-compilation-message-type",
        "gpu-shader-module-compilation-hint",
    ],
    "Buffer mapping and readback": [
        "get-mapped-range-error", "get-mapped-range-error-kind",
        "gpu-buffer-map-state", "gpu-map-mode", "map-async-error",
        "map-async-error-kind", "unmap-error", "unmap-error-kind",
    ],
    "Query sets": [
        "create-query-set-error", "create-query-set-error-kind", "gpu-query-set",
        "gpu-query-set-descriptor", "gpu-query-type",
        "gpu-compute-pass-timestamp-writes", "gpu-render-pass-timestamp-writes",
    ],
    "Errors delivered asynchronously: the host records a validation error "
    "against the call that caused it": [
        "gpu-error", "gpu-error-filter", "gpu-error-kind",
        "gpu-uncaptured-error-event", "pop-error-scope-error",
        "pop-error-scope-error-kind", "gpu-device-lost-info",
        "gpu-device-lost-reason",
    ],
    "Render bundles": [
        "gpu-render-bundle", "gpu-render-bundle-descriptor",
        "gpu-render-bundle-encoder", "gpu-render-bundle-encoder-descriptor",
    ],
}

# Functions and fields left out of definitions that are kept: the name of
# the definition, or "*" for all of them, and the member.
REMOVED_MEMBERS = [
    ("gpu-buffer", "map-state"),
    ("gpu-buffer", "map-async"),
    ("gpu-buffer", "get-mapped-range-get-with-copy"),
    ("gpu-buffer", "get-mapped-range-set-with-copy"),
    ("gpu-buffer", "unmap"),
    ("gpu-buffer-descriptor", "mapped-at-creation"),
    ("gpu-buffer-usage", "map-read"),
    ("gpu-buffer-usage", "map-write"),
    ("gpu-buffer-usage", "query-resolve"),
    ("gpu-command-encoder", "resolve-query-set"),
    ("gpu-compute-pass-descriptor", "timestamp-writes"),
    ("gpu-device", "adapter-info"),
    ("gpu-device", "destroy"),
    ("gpu-device", "create-compute-pipeline-async"),
    ("gpu-device", "create-render-pipeline-async"),
    ("gpu-device", "create-render-bundle-encoder"),
    ("gpu-device", "create-query-set"),
    ("gpu-device", "lost"),
    ("gpu-device", "push-error-scope"),
    ("gpu-device", "pop-error-scope"),
    ("gpu-device", "on-uncaptured-error"),
    ("gpu-queue", "on-submitted-work-done"),
    ("gpu-render-pass-descriptor", "occlusion-query-set"),
    ("gpu-render-pass-descriptor", "timestamp-writes"),
    ("gpu-render-pass-encoder", "begin-occlusion-query"),
    ("gpu-render-pass-encoder", "end-occlusion-query"),
    ("gpu-render-pass-encoder", "execute-bundles"),
    ("gpu-shader-module", "get-compilation-info"),
    ("gpu-shader-module-descriptor", "compilation-hints"),
    # Immediate data, which the virtual device has no room for.
    ("*", "set-immediates"),
    ("gpu-pipeline-layout-descriptor", "immediate-size"),
    ("gpu-supported-limits", "max-immediate-size"),
    # A feature the virtual device does not have.
    ("gpu-texture-view-descriptor", "swizzle"),
    # Labels are given when a thing is created and are for the host's
    # diagnostics; they cannot be read back or changed.
    ("*", "label: func"),
    ("*", "set-label"),
    ("*", "push-debug-group"),
    ("*", "pop-debug-group"),
    ("*", "insert-debug-marker"),
]


def definitions(text):
    """The definitions inside the interface, in order: (name, lines)."""
    body = text.split("interface webgpu {\n", 1)[1].rsplit("}", 1)[0]
    items, current = [], None
    for line in body.splitlines():
        start = re.match(r"  (record|resource|enum|variant|flags|type) (%?[a-z0-9-]+)", line)
        function = re.match(r"  ([a-z0-9-]+): func", line)
        if start or function:
            current = ((start.group(2) if start else function.group(1)), [line])
            items.append(current)
        elif current is not None:
            current[1].append(line)
    return items


def main():
    upstream = (HERE / "wasi-webgpu.wit.txt").read_text()
    removed = {name for names in REMOVED_ITEMS.values() for name in names} | {"get-gpu"}
    kept, used = [], set()
    for name, lines in definitions(upstream):
        if name in removed:
            used.add(name)
            continue
        out = []
        for line in lines:
            member = line.strip()
            dropped = False
            for owner, prefix in REMOVED_MEMBERS:
                if owner in ("*", name) and (
                    member.startswith(prefix + ":")
                    or member.startswith(prefix + ",")
                    or member.startswith(prefix)
                    and prefix.endswith("func")
                ):
                    used.add((owner, prefix))
                    dropped = True
            if not dropped:
                out.append(line)
        # A resource left with no functions is written without a body.
        if len(out) == 2 and out[0].endswith("{") and out[1].strip() == "}":
            out = [out[0][:-2] + ";"]
        kept.append((name, out))

    missing = [name for name in removed if name not in used]
    missing += [pair for pair in REMOVED_MEMBERS if pair not in used]
    if missing:
        sys.exit(f"upstream no longer has what was to be left out: {missing}")
    text = "\n".join("\n".join(lines) for _, lines in kept)
    for name in removed:
        if re.search(rf"[<( ]{re.escape(name)}[>,;) ]", text):
            sys.exit(f"`{name}` was left out but is still referred to")

    header = [
        "package softaux:plugin@2.0.0;",
        "",
        "/// What a visualizer draws through: a reduced copy of the WebGPU interface",
        "/// proposed for WASI.",
        "///",
        "/// GENERATED by wit/upstream/reduce.py. Do not edit; change the script.",
        "///",
        f"/// Taken from {UPSTREAM}",
        f"/// at revision {REVISION},",
        f"/// where it is the interface `webgpu` of the package `{PACKAGE}`.",
        "/// The pinned copy is wit/upstream/wasi-webgpu.wit.txt. What is kept is",
        "/// upstream's text unchanged, so that code written against the proposal needs",
        "/// little change. Left out:",
        "///",
    ]
    for reason in REMOVED_ITEMS:
        header.append(f"/// - {reason}.")
    header += [
        "/// - Immediate data, texture component swizzle, labels read back or changed",
        "///   after creation, and debug groups and markers.",
        "///",
        "/// A plugin does not ask for a device. It is handed one by the `visualizer`",
        "/// interface: a virtual device whose limits and features are the same on",
        "/// every machine. Shader modules and pipelines can be created only while",
        "/// `init` or `resize` runs. Nothing here waits: a call that is not valid is",
        "/// recorded against the plugin with the reason, and the object it returns is",
        "/// invalid, as in WebGPU.",
        "interface gpu {",
    ]
    (HERE.parent / "gpu.wit").write_text("\n".join(header) + "\n" + text + "\n}\n")
    print(f"kept {len(kept)} definitions, left out {len(removed)}")


if __name__ == "__main__":
    main()
