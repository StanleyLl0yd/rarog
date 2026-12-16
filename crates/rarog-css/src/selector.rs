use crate::{SelectorDependency, SelectorDependencyScope, SelectorInvalidationKey, Specificity};
use cssparser::{BasicParseErrorKind, ParseError, Parser, Token};
use rarog_dom::{Directionality, Document, DocumentMode, ElementData, Namespace, NodeId, NodeKind};

use std::{borrow::Cow, fmt::Write};

const MAX_SELECTOR_COMPOUNDS: usize = 64;
const MAX_SIMPLE_SELECTORS: usize = 64;
const MAX_NEGATION_DEPTH: usize = 8;
const MAX_NEGATION_ARGUMENTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeSelector {
    pub name: String,
    pub comparison: Option<AttributeComparison>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeComparison {
    pub operator: AttributeOperator,
    pub value: String,
    pub case: AttributeCase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeOperator {
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

impl AttributeOperator {
    fn as_str(self) -> &'static str {
        match self {
            Self::Equals => "=",
            Self::Includes => "~=",
            Self::DashMatch => "|=",
            Self::Prefix => "^=",
            Self::Suffix => "$=",
            Self::Substring => "*=",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeCase {
    DocumentDefault,
    AsciiInsensitive,
    Sensitive,
}

impl AttributeSelector {
    fn matches(&self, element: &ElementData) -> bool {
        let html = element.namespace == Namespace::Html;
        let name = if html && self.name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(self.name.to_ascii_lowercase())
        } else {
            Cow::Borrowed(self.name.as_str())
        };
        let Some(actual) = element.attributes.get(name.as_ref()) else {
            return false;
        };
        let Some(comparison) = &self.comparison else {
            return true;
        };
        let ascii_insensitive = match comparison.case {
            AttributeCase::DocumentDefault => html && html_attribute_value_ignores_case(&name),
            AttributeCase::AsciiInsensitive => true,
            AttributeCase::Sensitive => false,
        };
        comparison.matches(actual, ascii_insensitive)
    }
}

impl AttributeComparison {
    fn matches(&self, actual: &str, ascii_insensitive: bool) -> bool {
        let value = self.value.as_str();
        let equals = |candidate: &str| {
            if ascii_insensitive {
                candidate.eq_ignore_ascii_case(value)
            } else {
                candidate == value
            }
        };
        let prefix_matches = || actual.get(..value.len()).is_some_and(equals);
        match self.operator {
            AttributeOperator::Equals => equals(actual),
            AttributeOperator::Includes => actual.split_ascii_whitespace().any(equals),
            AttributeOperator::DashMatch => {
                equals(actual)
                    || (actual.as_bytes().get(value.len()) == Some(&b'-') && prefix_matches())
            }
            AttributeOperator::Prefix => !value.is_empty() && prefix_matches(),
            AttributeOperator::Suffix => {
                !value.is_empty()
                    && actual
                        .len()
                        .checked_sub(value.len())
                        .and_then(|start| actual.get(start..))
                        .is_some_and(equals)
            }
            AttributeOperator::Substring => {
                !value.is_empty()
                    && if ascii_insensitive {
                        actual
                            .to_ascii_lowercase()
                            .contains(&value.to_ascii_lowercase())
                    } else {
                        actual.contains(value)
                    }
            }
        }
    }
}

fn html_attribute_value_ignores_case(name: &str) -> bool {
    // HTML Standard, Case-sensitivity of selectors.
    matches!(
        name,
        "accept"
            | "accept-charset"
            | "align"
            | "alink"
            | "axis"
            | "bgcolor"
            | "charset"
            | "checked"
            | "clear"
            | "codetype"
            | "color"
            | "compact"
            | "declare"
            | "defer"
            | "dir"
            | "direction"
            | "disabled"
            | "enctype"
            | "face"
            | "frame"
            | "hreflang"
            | "http-equiv"
            | "lang"
            | "language"
            | "link"
            | "media"
            | "method"
            | "multiple"
            | "nohref"
            | "noresize"
            | "noshade"
            | "nowrap"
            | "readonly"
            | "rel"
            | "rev"
            | "rules"
            | "scope"
            | "scrolling"
            | "selected"
            | "shape"
            | "target"
            | "text"
            | "type"
            | "valign"
            | "valuetype"
            | "vlink"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PseudoClass {
    Root,
    FirstChild,
    LastChild,
    Dir(String),
    Not(Vec<CompoundSelector>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompoundSelector {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<AttributeSelector>,
    pub pseudo_classes: Vec<PseudoClass>,
    universal: bool,
    namespace: Option<Namespace>,
}

impl CompoundSelector {
    fn is_empty(&self) -> bool {
        !self.universal
            && self.tag.is_none()
            && self.id.is_none()
            && self.classes.is_empty()
            && self.attributes.is_empty()
            && self.pseudo_classes.is_empty()
    }

    fn simple_count(&self) -> usize {
        usize::from(self.universal || self.tag.is_some())
            + usize::from(self.id.is_some())
            + self.classes.len()
            + self.attributes.len()
            + self.pseudo_classes.len()
    }

    fn invalidation_key(&self) -> SelectorInvalidationKey {
        SelectorInvalidationKey {
            tag: self.tag.clone(),
            id: self.id.clone(),
            classes: self.classes.iter().cloned().collect(),
            attributes: self
                .attributes
                .iter()
                .flat_map(|attribute| [attribute.name.clone(), attribute.name.to_ascii_lowercase()])
                .collect(),
        }
    }

    fn matches(&self, document: &Document, node: NodeId) -> bool {
        let Some(node_data) = document.node(node) else {
            return false;
        };
        let NodeKind::Element(element) = &node_data.kind else {
            return false;
        };

        if self
            .namespace
            .as_ref()
            .is_some_and(|namespace| element.namespace != *namespace)
        {
            return false;
        }
        if let Some(tag) = &self.tag {
            if element.tag_name.as_str() != tag {
                return false;
            }
        }
        // Only ID and class selectors fold ASCII case in full quirks mode.
        let matches_name = |actual: &str, expected: &str| {
            if document.mode() == DocumentMode::Quirks {
                actual.eq_ignore_ascii_case(expected)
            } else {
                actual == expected
            }
        };
        if let Some(id) = &self.id {
            if !element
                .attributes
                .get("id")
                .is_some_and(|actual| matches_name(actual, id))
            {
                return false;
            }
        }
        if !self.classes.is_empty() {
            let Some(element_classes) = element.attributes.get("class") else {
                return false;
            };
            if self.classes.iter().any(|class| {
                !element_classes
                    .split_ascii_whitespace()
                    .any(|candidate| matches_name(candidate, class))
            }) {
                return false;
            }
        }
        if self
            .attributes
            .iter()
            .any(|attribute| !attribute.matches(element))
        {
            return false;
        }
        for pseudo_class in &self.pseudo_classes {
            if !matches_pseudo_class(document, node, pseudo_class) {
                return false;
            }
        }
        true
    }

    fn snapshot(&self) -> String {
        let mut output = String::new();
        if let Some(namespace) = &self.namespace {
            output.push_str(namespace.as_str());
            output.push('|');
        }
        output.push_str(self.tag.as_deref().unwrap_or("*"));
        if let Some(id) = &self.id {
            output.push('#');
            output.push_str(id);
        }
        for class in &self.classes {
            output.push('.');
            output.push_str(class);
        }
        for attribute in &self.attributes {
            output.push('[');
            let _ = cssparser::serialize_identifier(&attribute.name, &mut output);
            if let Some(comparison) = &attribute.comparison {
                output.push_str(comparison.operator.as_str());
                output.push('"');
                let _ = cssparser::CssStringWriter::new(&mut output).write_str(&comparison.value);
                output.push('"');
                match comparison.case {
                    AttributeCase::DocumentDefault => {}
                    AttributeCase::AsciiInsensitive => output.push_str(" i"),
                    AttributeCase::Sensitive => output.push_str(" s"),
                }
            }
            output.push(']');
        }
        for pseudo_class in &self.pseudo_classes {
            output.push(':');
            match pseudo_class {
                PseudoClass::Root => output.push_str("root"),
                PseudoClass::FirstChild => output.push_str("first-child"),
                PseudoClass::LastChild => output.push_str("last-child"),
                PseudoClass::Dir(direction) => {
                    output.push_str("dir(");
                    let _ = cssparser::serialize_identifier(direction, &mut output);
                    output.push(')');
                }
                PseudoClass::Not(arguments) => {
                    output.push_str("not(");
                    for (index, argument) in arguments.iter().enumerate() {
                        if index != 0 {
                            output.push_str(", ");
                        }
                        output.push_str(&argument.snapshot());
                    }
                    output.push(')');
                }
            }
        }
        output
    }

    fn specificity(&self) -> Specificity {
        let mut specificity = Specificity {
            ids: u16::from(self.id.is_some()),
            classes: self
                .classes
                .len()
                .saturating_add(self.attributes.len())
                .min(u16::MAX as usize) as u16,
            types: u16::from(self.tag.is_some()),
        };
        for pseudo in &self.pseudo_classes {
            match pseudo {
                PseudoClass::Not(arguments) => {
                    if let Some(argument) = arguments.iter().map(Self::specificity).max() {
                        specificity.add(argument);
                    }
                }
                _ => specificity.classes = specificity.classes.saturating_add(1),
            }
        }
        specificity
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    pub compounds: Vec<CompoundSelector>,
    pub combinators: Vec<Combinator>,
}

impl Selector {
    pub(crate) fn restrict_subject_namespace(&mut self, namespace: Namespace) {
        if let Some(subject) = self.compounds.last_mut() {
            subject.namespace = Some(namespace);
        }
    }

    pub fn specificity(&self) -> Specificity {
        let mut specificity = Specificity::default();
        for compound in &self.compounds {
            specificity.add(compound.specificity());
        }
        specificity
    }

    pub fn matches(&self, document: &Document, node: NodeId) -> bool {
        let Some(last) = self.compounds.len().checked_sub(1) else {
            return false;
        };
        self.matches_from(document, last, node)
    }

    fn matches_from(&self, document: &Document, part: usize, node: NodeId) -> bool {
        if !self.compounds[part].matches(document, node) {
            return false;
        }
        if part == 0 {
            return true;
        }

        match self.combinators[part - 1] {
            Combinator::Child => document
                .node(node)
                .and_then(|node| node.parent)
                .is_some_and(|parent| self.matches_from(document, part - 1, parent)),
            Combinator::Descendant => {
                let mut ancestor = document.node(node).and_then(|node| node.parent);
                while let Some(current) = ancestor {
                    if self.matches_from(document, part - 1, current) {
                        return true;
                    }
                    ancestor = document.node(current).and_then(|node| node.parent);
                }
                false
            }
            Combinator::NextSibling => previous_element_sibling(document, node)
                .is_some_and(|sibling| self.matches_from(document, part - 1, sibling)),
            Combinator::SubsequentSibling => preceding_element_siblings(document, node)
                .any(|sibling| self.matches_from(document, part - 1, sibling)),
        }
    }

    pub fn invalidation_key(&self) -> SelectorInvalidationKey {
        self.compounds
            .last()
            .map(CompoundSelector::invalidation_key)
            .unwrap_or_default()
    }

    pub(crate) fn dependencies(&self) -> Vec<SelectorDependency> {
        let mut dependencies = Vec::new();
        let last = self.compounds.len().saturating_sub(1);

        for (index, combinator) in self.combinators.iter().enumerate() {
            let scope = match combinator {
                Combinator::Descendant | Combinator::Child => SelectorDependencyScope::Descendants,
                Combinator::NextSibling | Combinator::SubsequentSibling => {
                    SelectorDependencyScope::FollowingSiblings
                }
            };
            dependencies.push(SelectorDependency {
                trigger: self.compounds[index].invalidation_key(),
                scope,
            });
        }

        if let Some(target) = self.compounds.get(last) {
            if !target.attributes.is_empty() {
                dependencies.push(SelectorDependency {
                    trigger: target.invalidation_key(),
                    scope: SelectorDependencyScope::SelfNode,
                });
            }
        }

        let has_contextual_pseudo = self
            .compounds
            .iter()
            .any(|compound| !compound.pseudo_classes.is_empty());
        if has_contextual_pseudo {
            dependencies.push(SelectorDependency {
                trigger: SelectorInvalidationKey::default(),
                scope: SelectorDependencyScope::SelfNode,
            });
        }
        let has_sibling_position_pseudo = self.compounds.iter().any(|compound| {
            compound
                .pseudo_classes
                .iter()
                .any(|pseudo| matches!(pseudo, PseudoClass::FirstChild | PseudoClass::LastChild))
        });
        if has_sibling_position_pseudo {
            dependencies.push(SelectorDependency {
                trigger: SelectorInvalidationKey::default(),
                scope: SelectorDependencyScope::SiblingSet,
            });
        }
        let pseudo_classes = || {
            self.compounds
                .iter()
                .flat_map(|compound| &compound.pseudo_classes)
        };
        let has_negation = pseudo_classes().any(|pseudo| matches!(pseudo, PseudoClass::Not(_)));
        let has_directionality =
            pseudo_classes().any(|pseudo| matches!(pseudo, PseudoClass::Dir(_)));
        if has_negation || has_directionality {
            dependencies.push(SelectorDependency {
                trigger: SelectorInvalidationKey {
                    attributes: if has_negation {
                        Default::default()
                    } else {
                        ["dir", "type", "value"]
                            .into_iter()
                            .map(String::from)
                            .collect()
                    },
                    ..SelectorInvalidationKey::default()
                },
                scope: SelectorDependencyScope::Document,
            });
        }

        dependencies.sort_by(|left, right| {
            left.scope
                .cmp(&right.scope)
                .then_with(|| left.trigger.tag.cmp(&right.trigger.tag))
                .then_with(|| left.trigger.id.cmp(&right.trigger.id))
                .then_with(|| left.trigger.classes.cmp(&right.trigger.classes))
                .then_with(|| left.trigger.attributes.cmp(&right.trigger.attributes))
        });
        dependencies.dedup();
        dependencies
    }

    pub(crate) fn snapshot(&self) -> String {
        let mut output = String::new();
        for (index, compound) in self.compounds.iter().enumerate() {
            if index > 0 {
                output.push_str(match self.combinators[index - 1] {
                    Combinator::Descendant => " ",
                    Combinator::Child => " > ",
                    Combinator::NextSibling => " + ",
                    Combinator::SubsequentSibling => " ~ ",
                });
            }
            output.push_str(&compound.snapshot());
        }
        output
    }
}

pub fn parse_selector(input: &str) -> Option<Selector> {
    let mut input = Parser::new(input);
    parse_selector_input(&mut input, 0).ok()
}

fn parse_selector_input<'i>(
    input: &mut Parser<'i>,
    negation_depth: usize,
) -> Result<Selector, ParseError<()>> {
    let mut compounds = Vec::new();
    let mut combinators = Vec::new();
    let mut current = CompoundSelector::default();
    let mut pending_whitespace = false;

    loop {
        let token = match input.next_including_whitespace_and_comments() {
            Ok(token) => token.clone(),
            Err(error) if matches!(error.kind, BasicParseErrorKind::EndOfInput) => break,
            Err(error) => return Err(error.into()),
        };

        match token {
            Token::Comment(_) => continue,
            Token::WhiteSpace(_) => {
                if !current.is_empty() {
                    pending_whitespace = true;
                }
                continue;
            }
            Token::Delim('>') | Token::Delim('+') | Token::Delim('~') => {
                if current.is_empty() || negation_depth != 0 {
                    return Err(ParseError::custom(()));
                }
                push_compound(&mut compounds, std::mem::take(&mut current))?;
                combinators.push(match token {
                    Token::Delim('>') => Combinator::Child,
                    Token::Delim('+') => Combinator::NextSibling,
                    Token::Delim('~') => Combinator::SubsequentSibling,
                    _ => unreachable!(),
                });
                pending_whitespace = false;
            }
            token => {
                if pending_whitespace && !current.is_empty() {
                    if negation_depth != 0 {
                        return Err(ParseError::custom(()));
                    }
                    push_compound(&mut compounds, std::mem::take(&mut current))?;
                    combinators.push(Combinator::Descendant);
                }
                pending_whitespace = false;
                parse_simple_selector(input, token, &mut current, negation_depth)?;
                if current.simple_count() > MAX_SIMPLE_SELECTORS {
                    return Err(ParseError::custom(()));
                }
            }
        }
    }

    if current.is_empty() {
        if compounds.is_empty() || combinators.len() >= compounds.len() {
            return Err(ParseError::custom(()));
        }
    } else {
        push_compound(&mut compounds, current)?;
    }

    if compounds.len() != combinators.len().saturating_add(1) {
        return Err(ParseError::custom(()));
    }

    Ok(Selector {
        compounds,
        combinators,
    })
}

fn push_compound(
    compounds: &mut Vec<CompoundSelector>,
    compound: CompoundSelector,
) -> Result<(), ParseError<()>> {
    if compound.is_empty() || compounds.len() >= MAX_SELECTOR_COMPOUNDS {
        return Err(ParseError::custom(()));
    }
    compounds.push(compound);
    Ok(())
}

fn parse_simple_selector<'i>(
    input: &mut Parser<'i>,
    token: Token<'i>,
    compound: &mut CompoundSelector,
    negation_depth: usize,
) -> Result<(), ParseError<()>> {
    match token {
        Token::Ident(tag) if compound.is_empty() => {
            compound.tag = Some(tag.to_ascii_lowercase());
        }
        Token::Delim('*') if compound.is_empty() => {
            compound.universal = true;
        }
        Token::IDHash(id) if compound.id.is_none() => {
            compound.id = Some(id.to_string());
        }
        Token::Delim('.') => match next_compact_token(input)? {
            Token::Ident(class) => compound.classes.push(class.to_string()),
            _ => return Err(ParseError::custom(())),
        },
        Token::SquareBracketBlock => {
            let attribute = input.parse_nested_block(parse_attribute_selector)?;
            compound.attributes.push(attribute);
        }
        Token::Colon => match next_compact_token(input)? {
            Token::Ident(name) => {
                let pseudo_class = match name.to_ascii_lowercase().as_str() {
                    "root" => PseudoClass::Root,
                    "first-child" => PseudoClass::FirstChild,
                    "last-child" => PseudoClass::LastChild,
                    _ => return Err(ParseError::custom(())),
                };
                compound.pseudo_classes.push(pseudo_class);
            }
            Token::Function(name) if name.eq_ignore_ascii_case("dir") => {
                let direction = input.parse_nested_block(|input| {
                    let direction = input.expect_ident()?.to_ascii_lowercase();
                    Ok(direction)
                })?;
                compound.pseudo_classes.push(PseudoClass::Dir(direction));
            }
            Token::Function(name)
                if name.eq_ignore_ascii_case("not") && negation_depth < MAX_NEGATION_DEPTH =>
            {
                let arguments = input.parse_nested_block(|input| {
                    let mut count = 0;
                    input.parse_comma_separated(|input| {
                        count += 1;
                        if count > MAX_NEGATION_ARGUMENTS {
                            return Err(ParseError::custom(()));
                        }
                        let selector = parse_selector_input(input, negation_depth + 1)?;
                        selector
                            .compounds
                            .into_iter()
                            .next()
                            .ok_or_else(|| ParseError::custom(()))
                    })
                })?;
                compound.pseudo_classes.push(PseudoClass::Not(arguments));
            }
            _ => return Err(ParseError::custom(())),
        },
        _ => return Err(ParseError::custom(())),
    }
    Ok(())
}

fn next_compact_token<'i>(input: &mut Parser<'i>) -> Result<Token<'i>, ParseError<()>> {
    loop {
        let token = input.next_including_whitespace_and_comments()?.clone();
        match token {
            Token::Comment(_) => continue,
            Token::WhiteSpace(_) => return Err(ParseError::custom(())),
            token => return Ok(token),
        }
    }
}

fn parse_attribute_selector<'i>(
    input: &mut Parser<'i>,
) -> Result<AttributeSelector, ParseError<()>> {
    let name = input.expect_ident()?.to_string();
    if input.is_exhausted() {
        return Ok(AttributeSelector {
            name,
            comparison: None,
        });
    }

    let operator = match input.next()? {
        Token::Delim('=') => AttributeOperator::Equals,
        Token::IncludeMatch => AttributeOperator::Includes,
        Token::DashMatch => AttributeOperator::DashMatch,
        Token::PrefixMatch => AttributeOperator::Prefix,
        Token::SuffixMatch => AttributeOperator::Suffix,
        Token::SubstringMatch => AttributeOperator::Substring,
        _ => return Err(ParseError::custom(())),
    };
    let value = input.expect_ident_or_string()?.to_string();
    let case = if input.is_exhausted() {
        AttributeCase::DocumentDefault
    } else {
        match input.expect_ident()? {
            flag if flag.eq_ignore_ascii_case("i") => AttributeCase::AsciiInsensitive,
            flag if flag.eq_ignore_ascii_case("s") => AttributeCase::Sensitive,
            _ => return Err(ParseError::custom(())),
        }
    };
    input.expect_exhausted()?;
    Ok(AttributeSelector {
        name,
        comparison: Some(AttributeComparison {
            operator,
            value,
            case,
        }),
    })
}

fn matches_pseudo_class(document: &Document, node: NodeId, pseudo_class: &PseudoClass) -> bool {
    match pseudo_class {
        PseudoClass::Root => {
            document.node(node).and_then(|node| node.parent) == Some(document.root())
        }
        PseudoClass::FirstChild => previous_element_sibling(document, node).is_none(),
        PseudoClass::LastChild => next_element_sibling(document, node).is_none(),
        PseudoClass::Dir(direction) => match direction.as_str() {
            "ltr" => document.directionality(node) == Some(Directionality::LeftToRight),
            "rtl" => document.directionality(node) == Some(Directionality::RightToLeft),
            _ => false,
        },
        PseudoClass::Not(arguments) => !arguments
            .iter()
            .any(|argument| argument.matches(document, node)),
    }
}

fn previous_element_sibling(document: &Document, node: NodeId) -> Option<NodeId> {
    let parent = document.node(node)?.parent?;
    let children = document.children(parent)?;
    let position = children.iter().position(|child| *child == node)?;
    children[..position]
        .iter()
        .rev()
        .copied()
        .find(|candidate| is_element(document, *candidate))
}

fn next_element_sibling(document: &Document, node: NodeId) -> Option<NodeId> {
    let parent = document.node(node)?.parent?;
    let children = document.children(parent)?;
    let position = children.iter().position(|child| *child == node)?;
    children[position + 1..]
        .iter()
        .copied()
        .find(|candidate| is_element(document, *candidate))
}

fn preceding_element_siblings<'a>(
    document: &'a Document,
    node: NodeId,
) -> impl Iterator<Item = NodeId> + 'a {
    let siblings = document
        .node(node)
        .and_then(|node| node.parent)
        .and_then(|parent| document.children(parent))
        .and_then(|children| {
            children
                .iter()
                .position(|child| *child == node)
                .map(|position| &children[..position])
        })
        .unwrap_or(&[]);
    siblings
        .iter()
        .rev()
        .copied()
        .filter(|candidate| is_element(document, *candidate))
}

fn is_element(document: &Document, node: NodeId) -> bool {
    document
        .node(node)
        .is_some_and(|node| matches!(node.kind, NodeKind::Element(_)))
}
