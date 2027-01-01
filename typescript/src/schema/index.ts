/** Build preflight validators for trusted, static JSON Schema catalogs in Node. */
export {
  compileValidators, createValidatorCompiler,
  type CompileOptions, type CompileResult, type CompileStats, type ValidatorCompiler,
} from "./compiler.js";
export { SchemaCompilationError, type Diagnostic } from "./diagnostics.js";
export { ArtifactError, verifyArtifacts, type ArtifactFiles, type ArtifactManifest } from "./artifacts.js";
