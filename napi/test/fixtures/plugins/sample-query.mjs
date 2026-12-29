import { definePlugin, defineRule } from "oxstyle/plugin";

export default definePlugin({
  meta: { name: "sample-query", version: "1.0.0" },
  rules: {
    "sample/selector-no-id": defineRule({
      meta: {
        description: "Disallow id selectors in qualified rules.",
        messages: { unexpected: 'Unexpected id selector "{{selector}}".' },
      },
      interests: { nodes: ["QualifiedRule"], views: ["selector"] },
      validateOptions(value) {
        return value === true
          ? []
          : [{ message: 'Expected true for "sample/selector-no-id".' }];
      },
      visit: {
        QualifiedRule(rule, context) {
          if (!rule.selector) return;
          if (
            !Object.isFrozen(rule) ||
            !Object.isFrozen(rule.selector) ||
            !Object.isFrozen(rule.selector.tokens)
          ) {
            throw new Error("Expected a frozen projected selector view");
          }
          for (const token of rule.selector.tokens) {
            if (!token.text.startsWith("#")) continue;
            context.report({
              node: token,
              messageId: "unexpected",
              data: { selector: token.text },
            });
          }
        },
      },
    }),
    "sample/media-prelude": defineRule({
      meta: {
        description: "Disallow the deprecated print media type.",
        messages: { deprecated: 'Unexpected deprecated media type "{{media}}".' },
      },
      interests: { nodes: ["AtRule"], views: ["prelude"] },
      validateOptions(value) {
        return value === true
          ? []
          : [{ message: 'Expected true for "sample/media-prelude".' }];
      },
      visit: {
        AtRule(rule, context) {
          if (rule.name.toLowerCase() !== "media" || !rule.prelude) return;
          if (
            !Object.isFrozen(rule) ||
            !Object.isFrozen(rule.prelude) ||
            !Object.isFrozen(rule.prelude.tokens)
          ) {
            throw new Error("Expected a frozen projected prelude view");
          }
          for (const token of rule.prelude.tokens) {
            if (token.text !== "print") continue;
            context.report({
              node: token,
              messageId: "deprecated",
              data: { media: token.text },
            });
          }
        },
      },
    }),
  },
});
