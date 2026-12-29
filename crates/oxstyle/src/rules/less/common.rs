//! Shared helpers for the built-in `stylelint-less` rules.

pub use crate::rules::scss::common::{AtRuleView, NodeKind, Tree, build_tree};

pub fn is_standard_syntax_at_rule(rule: &AtRuleView<'_>) -> bool {
    if !rule.has_block && rule.params.is_empty() {
        return false;
    }
    if rule.is_mixin {
        return false;
    }
    if rule.is_variable
        || (!rule.has_block && rule.after_name.is_empty() && rule.params.starts_with('('))
    {
        return false;
    }
    true
}

pub fn is_valid_variable(rule: &AtRuleView<'_>) -> bool {
    if rule.name == "each" {
        return true;
    }
    (rule.is_variable && rule.after_name.contains(':')) || rule.is_mixin
}

pub fn is_each_function(rule: &AtRuleView<'_>) -> bool {
    rule.is_function && rule.name == "each"
}

/// Calls `visit` for every `#` value word (including words inside functions except `url(...)`),
/// in walk order, without allocating.
pub fn for_each_hex_word_in_value<'a>(
    source: &'a str,
    span: oxc_css_parser::Span,
    mut visit: impl FnMut(&'a str),
) {
    let value = source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("");
    crate::utils::scan::for_each_value_word(value, |word| {
        if word.starts_with('#') {
            visit(word);
        }
    });
}

pub fn tree<'a>(ctx: &mut crate::context::LintContext<'a>) -> Tree<'a> {
    build_tree(ctx)
}

#[cfg(test)]
mod tests {
    use oxc_css_parser::Span;

    use super::*;

    fn at_rule<'a>(name: &'a str, params: &'a str) -> AtRuleView<'a> {
        AtRuleView {
            name,
            name_span: Span { start: 0, end: 0 },
            params,
            params_span: Span { start: 0, end: 0 },
            after_name: ":",
            has_block: false,
            is_variable: false,
            is_mixin: false,
            is_function: false,
        }
    }

    #[test]
    fn at_rule_classification_covers_standard_mixin_and_variable_forms() {
        let mut rule = at_rule("media", "(min-width: 1px)");
        rule.has_block = true;
        assert!(is_standard_syntax_at_rule(&rule));

        let mut bare = at_rule("charset", "");
        bare.has_block = false;
        assert!(!is_standard_syntax_at_rule(&bare));

        let mut mixin = at_rule("include", "foo");
        mixin.is_mixin = true;
        assert!(!is_standard_syntax_at_rule(&mixin));
        assert!(is_valid_variable(&mixin));

        let mut variable = at_rule("color", "#fff");
        variable.is_variable = true;
        assert!(!is_standard_syntax_at_rule(&variable));
        assert!(is_valid_variable(&variable));
        variable.after_name = "";
        assert!(!is_valid_variable(&variable));

        let mut parens_without_block = at_rule("media", "(min-width: 1px)");
        parens_without_block.has_block = false;
        parens_without_block.after_name = "";
        assert!(!is_standard_syntax_at_rule(&parens_without_block));

        let each = at_rule("each", "@list");
        assert!(is_valid_variable(&each));
        let mut function = at_rule("each", "(@x)");
        function.is_function = true;
        assert!(is_each_function(&function));
        assert!(!is_each_function(&at_rule("other", "(@x)")));
        assert!(!is_each_function(&each));
    }

    #[test]
    fn value_hex_walk_skips_url_and_division_but_descends_into_functions() {
        let source = "1px solid #FFF url(#not-a-color) rgba(#ABC, 0.5) 10px/2";
        let mut words = Vec::new();
        crate::utils::scan::for_each_value_word(source, |word| words.push(word));
        assert_eq!(
            words,
            vec!["1px", "solid", "#FFF", "#ABC", "0.5", "10px", "2"]
        );
        let mut hex = Vec::new();
        for_each_hex_word_in_value(
            source,
            Span {
                start: 0,
                end: source.len() as u32,
            },
            |word| hex.push(word),
        );
        assert_eq!(hex, vec!["#FFF", "#ABC"]);
    }
}
