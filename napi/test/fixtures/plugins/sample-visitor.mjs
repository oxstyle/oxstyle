import { definePlugin, defineRule } from "oxstyle/plugin";

export default definePlugin({
  meta: { name: "sample-visitor", version: "1.0.0" },
  rules: {
    "sample/color-no-hex": defineRule({
      meta: {
        description: "Disallow hex colors in color properties.",
        fixable: "safe",
        messages: { unexpected: 'Unexpected hex color "{{color}}".' },
      },
      interests: { nodes: ["Declaration"], views: ["value"] },
      validateOptions(value) {
        return value === true
          ? []
          : [{ message: 'Expected true for "sample/color-no-hex".', path: "primary" }];
      },
      visit: {
        Declaration(decl, context) {
          if (decl.prop !== "color" || decl.value === undefined) return;
          if (
            !Object.isFrozen(decl) ||
            !Object.isFrozen(decl.value) ||
            !Object.isFrozen(decl.value.tokens)
          ) {
            throw new Error("Expected a frozen projected declaration view");
          }
          for (const token of decl.value.tokens) {
            if (!/^#[0-9a-f]+$/i.test(token.text)) continue;
            context.report({
              node: token,
              messageId: "unexpected",
              data: { color: token.text },
              fix: {
                kind: "safe",
                edits: [context.edit.replace(token.span, "currentColor")],
              },
            });
          }
        },
      },
    }),
  },
});
