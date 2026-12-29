import { definePlugin, defineRule } from "oxstyle/plugin";

export default definePlugin({
  meta: { name: "test-safety", version: "1.0.0" },
  rules: {
    "test/suggestion": defineRule({
      meta: {
        fixable: "suggestion",
        messages: { unexpected: 'Prefer currentColor over "{{color}}".' },
      },
      interests: { nodes: ["Declaration"], views: ["value"] },
      visit: {
        Declaration(decl, context) {
          if (decl.prop !== "color" || !decl.value) return;
          for (const token of decl.value.tokens) {
            if (token.text !== "#fff") continue;
            context.report({
              node: token,
              messageId: "unexpected",
              data: { color: token.text },
              fix: {
                kind: "suggestion",
                edits: [context.edit.replace(token.span, "currentColor")],
              },
            });
          }
        },
      },
    }),
    "test/rollback": defineRule({
      meta: {
        fixable: "safe",
        messages: { broken: "Replace the stylesheet." },
      },
      interests: { nodes: ["Stylesheet"] },
      visit: {
        Stylesheet(node, context) {
          context.report({
            node,
            messageId: "broken",
            fix: {
              kind: "safe",
              edits: [context.edit.replace(node.span, "a {")],
            },
          });
        },
      },
    }),
    "test/steps": defineRule({
      meta: {
        fixable: "safe",
        messages: { step: "Advance {{from}}." },
      },
      interests: { nodes: ["Declaration"], views: ["value"] },
      visit: {
        Declaration(decl, context) {
          if (!decl.value) return;
          for (const token of decl.value.tokens) {
            if (token.text !== "one" && token.text !== "two") continue;
            context.report({
              node: token,
              messageId: "step",
              data: { from: token.text },
              fix: {
                kind: "safe",
                edits: [context.edit.replace(token.span, token.text === "one" ? "two" : "three")],
              },
            });
          }
        },
      },
    }),
    "test/overlap": defineRule({
      meta: {
        fixable: "safe",
        messages: { first: "First overlapping fix.", second: "Second overlapping fix." },
      },
      interests: { nodes: ["Declaration"], views: ["value"] },
      visit: {
        Declaration(decl, context) {
          if (!decl.value) return;
          for (const token of decl.value.tokens) {
            if (token.text !== "#fff") continue;
            context.report({
              node: token,
              messageId: "first",
              fix: {
                kind: "safe",
                edits: [context.edit.replace(token.span, "#000")],
              },
            });
            context.report({
              node: token,
              messageId: "second",
              fix: {
                kind: "safe",
                edits: [context.edit.replace(token.span, "#111")],
              },
            });
          }
        },
      },
    }),
  },
});
