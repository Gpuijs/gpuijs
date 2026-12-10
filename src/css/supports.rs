//! Shared feature detection for the stylesheet cascade and the JavaScript CSS API.

use cssparser::{Parser, ParserInput};
use lightningcss::properties::custom::{CustomPropertyName, TokenList, TokenOrValue};
use lightningcss::properties::{CSSWideKeyword, Property, PropertyId};
use lightningcss::rules::supports::SupportsCondition;
use lightningcss::selector::{Component, PseudoClass, PseudoElement, Selector};
use lightningcss::stylesheet::ParserOptions;
use lightningcss::traits::{Parse, ParseWithOptions};
use parcel_selectors::parser::NthType;

pub(super) fn matches(condition: &SupportsCondition) -> bool {
    match condition {
        SupportsCondition::Not(condition) => !matches(condition),
        SupportsCondition::And(conditions) => conditions.iter().all(matches),
        SupportsCondition::Or(conditions) => conditions.iter().any(matches),
        SupportsCondition::Declaration { property_id, value } => {
            supports_declaration(property_id.clone(), value)
        }
        SupportsCondition::Selector(selector) => {
            let mut input = ParserInput::new(selector);
            let options = ParserOptions::default();
            Parser::new(&mut input)
                .parse_entirely(|input| Selector::parse_with_options(input, &options))
                .is_ok_and(|selector| supports_selector(&selector))
        }
        SupportsCondition::Unknown(_) => false,
    }
}

pub(crate) fn query(query: &str, value: Option<&str>) -> bool {
    if let Some(value) = value {
        return PropertyId::parse_string(query)
            .is_ok_and(|property_id| supports_declaration(property_id, value));
    }
    if let Ok(condition) = SupportsCondition::parse_string(query) {
        return matches(&condition);
    }
    // CSS.supports() also accepts a declaration without the parentheses required in @supports.
    let condition = format!("({query})");
    SupportsCondition::parse_string(&condition).is_ok_and(|condition| matches(&condition))
}

fn supports_declaration(property_id: PropertyId, value: &str) -> bool {
    if let PropertyId::Custom(CustomPropertyName::Unknown(name)) = &property_id {
        return name.eq_ignore_ascii_case("scroll-behavior")
            && (super::props::ScrollBehavior::parse(value).is_some()
                || Property::parse_string(property_id, value, ParserOptions::default())
                    .is_ok_and(|p| matches!(p, Property::Custom(custom) if contains_substitution(&custom.value))));
    }
    let mut input = ParserInput::new(value);
    let mut parser = Parser::new(&mut input);
    let options = ParserOptions::default();
    match parser.parse_entirely(|input| Property::parse(property_id, input, &options)) {
        Ok(Property::Unparsed(property)) => {
            CSSWideKeyword::parse_string(value).is_ok() || contains_substitution(&property.value)
        }
        Ok(_) => true,
        Err(_) => false,
    }
}

fn contains_substitution(tokens: &TokenList) -> bool {
    tokens.0.iter().any(|token| match token {
        TokenOrValue::Var(_) | TokenOrValue::Env(_) | TokenOrValue::UnresolvedColor(_) => true,
        TokenOrValue::Function(function) => contains_substitution(&function.arguments),
        _ => false,
    })
}

fn supports_selector(selector: &Selector) -> bool {
    selector
        .iter_raw_match_order()
        .all(|component| match component {
            Component::NonTSPseudoClass(
                PseudoClass::Custom { .. } | PseudoClass::CustomFunction { .. },
            )
            | Component::PseudoElement(
                PseudoElement::Custom { .. } | PseudoElement::CustomFunction { .. },
            )
            | Component::Nesting
            | Component::NthOf(_) => false,
            Component::Nth(nth) => !matches!(nth.ty, NthType::Col | NthType::LastCol),
            Component::Is(selectors)
            | Component::Where(selectors)
            | Component::Any(_, selectors)
            | Component::Negation(selectors) => selectors.iter().all(supports_selector),
            Component::Has(selectors) => selectors.iter().all(supports_selector),
            Component::Slotted(selector) | Component::Host(Some(selector)) => {
                supports_selector(selector)
            }
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    use super::query;

    #[test]
    fn checks_declaration_syntax_and_substitutions() {
        for (name, value) in [
            ("DISPLAY", "grid"),
            ("width", "inherit"),
            ("width", "calc(1em + var(--gap))"),
            ("--gap", "1em"),
        ] {
            assert!(query(name, Some(value)), "{name}: {value}");
        }
        for (name, value) in [
            ("display", "grid; color: red"),
            ("width", "var(invalid)"),
            ("unknown-property", "var(--gap)"),
            ("all", "inherit trailing"),
        ] {
            assert!(!query(name, Some(value)), "{name}: {value}");
        }
    }

    #[test]
    fn checks_conditions_and_single_selectors() {
        assert!(query("display: grid", None));
        assert!(query("selector(.card:has(> .label))", None));
        assert!(query("not (display: unsupported-grid)", None));
        assert!(!query("selector(.card, .label)", None));
        assert!(!query("selector(.card:is(.label, :gpuijs-unknown))", None));
        assert!(!query(
            "(display: grid) and (not-a-property: enabled)",
            None
        ));
    }
}
