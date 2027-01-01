import type Ajv from "ajv";

/**
 * Ajv 8 can initialize a parent's evaluated properties inside a conditional
 * dependentSchemas branch. Compile that keyword in its own evaluation scope
 * and merge the unconditional annotations even when no dependency is present.
 */
export function preserveEvaluations(ajv: Ajv): void {
  const rule = ajv.getKeyword("dependentSchemas");
  if (typeof rule === "boolean" || !("code" in rule)) return;
  ajv.removeKeyword("dependentSchemas").addKeyword({
    ...rule, before: "unevaluatedProperties",
    code(context, type) {
      const parent = { ...context.it, items: undefined };
      context.it.props = undefined;
      rule.code(context, type);
      context.mergeEvaluated(parent);
    },
  });

  // The generated dynamic lookup reads props[key]. Make its map a dictionary
  // so inherited Object names cannot silently count as evaluated properties.
  const remaining = ajv.getKeyword("unevaluatedProperties");
  if (typeof remaining === "boolean" || !("code" in remaining)) return;
  // Resolve code generation primitives from the same optional peer as the caller.
  const {Name, _} = ajv.constructor as unknown as typeof import("ajv");
  // Pattern matches can contribute arbitrary input keys, including __proto__.
  // Use a dictionary before recording them, then merge sibling annotations.
  const patterns = ajv.getKeyword("patternProperties");
  if (typeof patterns !== "boolean" && "code" in patterns) {
    ajv.removeKeyword("patternProperties").addKeyword({
      ...patterns, before: "dependentSchemas",
      code(context, type) {
        const parent = { ...context.it, items: undefined };
        context.it.props = context.gen.var("patternKeys", _`Object.create(null)`);
        patterns.code(context, type);
        context.mergeEvaluated(parent);
      },
    });
  }
  ajv.removeKeyword("unevaluatedProperties").addKeyword({
    ...remaining,
    code(context, type) {
      const props = context.it.props;
      if (props instanceof Name) {
        context.it.props = context.gen.const("evaluatedKeys",
          _`${props} === true ? true : Object.assign(Object.create(null), ${props})`);
      }
      remaining.code(context, type);
    },
  });
}
