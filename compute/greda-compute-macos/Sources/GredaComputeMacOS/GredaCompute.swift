// GredaCompute.swift — Core ML / ANE compute shim (ADR-0005 / ADR-0007).
//
// Wraps a compiled Core ML embedding model with `MLComputeUnits.all` and
// exposes a minimal C ABI (see include/greda_compute.h) so the Rust engine can
// reach the Apple Neural Engine without linking Swift/ObjC into greda-core.
//
// STATUS (S5 spike verdict, docs/spikes/s5-ane.md): the Core ML conversion of
// nomic-embed-code (a 7B qwen2 model) is DEFERRED — the active backend is
// `ort` + CoreML EP. This shim is the disposable ANE path ADR-0007 describes:
// it compiles and links today; it becomes live once a validated, ANE-resident
// `.mlmodelc` exists. The input contract below (see `embed`) is finalized then.
//
// Threading: `Context` is not thread-safe; use one per worker (ADR-0005).

import CoreML
import Foundation

private let embedDim = 768

// Status codes — keep in sync with include/greda_compute.h.
private let kOK: Int32 = 0
private let kErrNullCtx: Int32 = 1
private let kErrBadUTF8: Int32 = 2
private let kErrPrediction: Int32 = 3
private let kErrOutputShape: Int32 = 4

/// Opaque per-model context handed back across the C ABI as `void *`.
final class Context {
    let model: MLModel
    /// Name of the model's text/token input feature, resolved at load time.
    let inputName: String
    /// Name of the model's embedding output feature, resolved at load time.
    let outputName: String

    init(model: MLModel, inputName: String, outputName: String) {
        self.model = model
        self.inputName = inputName
        self.outputName = outputName
    }
}

/// Load a compiled Core ML model (.mlmodelc) with all compute units enabled so
/// Core ML may place the encoder on the Neural Engine.
@_cdecl("greda_compute_init")
public func greda_compute_init(_ modelPath: UnsafePointer<CChar>?) -> UnsafeMutableRawPointer? {
    guard let modelPath, let path = String(validatingUTF8: modelPath) else {
        return nil
    }
    let url = URL(fileURLWithPath: path)

    let config = MLModelConfiguration()
    // The whole point of the shim (ADR-0005): let Core ML use the ANE.
    config.computeUnits = .all

    guard let model = try? MLModel(contentsOf: url, configuration: config) else {
        return nil
    }

    // Resolve the input/output feature names from the model description rather
    // than hard-coding them, so the same shim works across conversions.
    let desc = model.modelDescription
    guard let inputName = desc.inputDescriptionsByName.keys.first,
          let outputName = firstMultiArrayOutput(desc) ?? desc.outputDescriptionsByName.keys.first
    else {
        return nil
    }

    let ctx = Context(model: model, inputName: inputName, outputName: outputName)
    // Hand ownership to the caller as a retained opaque pointer.
    return Unmanaged.passRetained(ctx).toOpaque()
}

/// Embed one UTF-8 text into `out` (>= 768 floats). Returns 0 on success.
///
/// Input contract (finalized when the conversion lands): the text is passed to
/// the model's first input feature. If that feature is a String, Core ML runs
/// an embedded tokenizer; if it is an MLMultiArray, the caller is expected to
/// have converted the conversion to accept a string — until then this path
/// returns `kErrPrediction` for non-string inputs, loudly, rather than guessing.
@_cdecl("greda_compute_embed")
public func greda_compute_embed(
    _ ctxPtr: UnsafeMutableRawPointer?,
    _ textPtr: UnsafePointer<UInt8>?,
    _ textLen: Int,
    _ out: UnsafeMutablePointer<Float>?
) -> Int32 {
    guard let ctxPtr, let out else { return kErrNullCtx }
    let ctx = Unmanaged<Context>.fromOpaque(ctxPtr).takeUnretainedValue()

    let text: String
    if let textPtr, textLen > 0 {
        let buffer = UnsafeBufferPointer(start: textPtr, count: textLen)
        guard let decoded = String(bytes: buffer, encoding: .utf8) else {
            return kErrBadUTF8
        }
        text = decoded
    } else {
        text = ""
    }

    let inputDesc = ctx.model.modelDescription.inputDescriptionsByName[ctx.inputName]
    let featureValue: MLFeatureValue
    switch inputDesc?.type {
    case .string:
        featureValue = MLFeatureValue(string: text)
    default:
        // Tokenization-in-Swift is out of scope for the deferred shim; the
        // conversion is expected to embed the tokenizer and take a string.
        return kErrPrediction
    }

    guard
        let provider = try? MLDictionaryFeatureProvider(dictionary: [ctx.inputName: featureValue]),
        let prediction = try? ctx.model.prediction(from: provider),
        let value = prediction.featureValue(for: ctx.outputName),
        let array = value.multiArrayValue
    else {
        return kErrPrediction
    }

    if array.count < embedDim {
        return kErrOutputShape
    }

    // Copy the first 768 floats out and L2-normalize (Encoder contract).
    copyAndNormalize(array, into: out)
    return kOK
}

/// Release a context created by `greda_compute_init`.
@_cdecl("greda_compute_free")
public func greda_compute_free(_ ctxPtr: UnsafeMutableRawPointer?) {
    guard let ctxPtr else { return }
    Unmanaged<Context>.fromOpaque(ctxPtr).release()
}

// MARK: - Helpers

/// Prefer an output feature that is an MLMultiArray (the embedding vector).
private func firstMultiArrayOutput(_ desc: MLModelDescription) -> String? {
    for (name, d) in desc.outputDescriptionsByName where d.type == .multiArray {
        return name
    }
    return nil
}

/// Copy `embedDim` floats from `array` into `out`, converting dtype as needed,
/// then L2-normalize in place.
private func copyAndNormalize(_ array: MLMultiArray, into out: UnsafeMutablePointer<Float>) {
    var norm: Float = 0
    for i in 0..<embedDim {
        let v = array[i].floatValue
        out[i] = v
        norm += v * v
    }
    norm = norm.squareRoot()
    if norm > 0 {
        for i in 0..<embedDim {
            out[i] /= norm
        }
    }
}
