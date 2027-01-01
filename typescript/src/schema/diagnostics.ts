/** Build diagnostics refer to the source catalog. No instance data is retained. */
export interface Diagnostic {
  id: string;
  phase: "schema" | "prepare" | "compile" | "group";
  path: string;
  keyword?: string;
  message: string;
}

export class SchemaCompilationError extends Error {
  constructor(readonly diagnostics: Diagnostic[]) {
    super(diagnostics.map(d => `Schema ${JSON.stringify(d.id)} at #${d.path}: ${d.message}`).join("\n"));
    this.name = "SchemaCompilationError";
  }
}

export class UnsupportedSchemaError extends Error {
  constructor(readonly path: string, readonly keyword: string, message: string) {
    super(message);
  }
}
