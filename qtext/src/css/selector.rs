// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QCss selectors and the cascade: Selector::specificity, pseudoElement and
// pseudoClass (qcssparser.cpp:1967-2006), StyleSheet::buildIndexes (:2008-2058) and
// StyleSelector (qcssparser_p.h:654-687, qcssparser.cpp:2060-2304: nodeNameEquals, nodeIds,
// selectorMatches, basicSelectorMatches, matchRule, styleRulesForNode, declarationsForNode).
// SPDX-License-Identifier: LGPL-3.0-only

use super::qstring::{eq_ci, to_lower, utf16};
use super::*;

impl Selector {
    /// Selector::specificity.
    pub fn specificity(&self) -> i32 {
        let mut val = 0;
        for sel in &self.basic_selectors {
            if !sel.element_name.is_empty() {
                val += 1;
            }
            val += (sel.pseudos.len() + sel.attribute_selectors.len()) as i32 * 0x10;
            val += sel.ids.len() as i32 * 0x100;
        }
        val
    }

    /// Selector::pseudoElement: the first pseudo of the last basic selector, when it is not a
    /// known pseudo-class.
    pub fn pseudo_element(&self) -> String {
        match self.basic_selectors.last() {
            Some(bs) if !bs.pseudos.is_empty() && bs.pseudos[0].type_ == pseudo_class::UNKNOWN => bs.pseudos[0].name.clone(),
            _ => String::new(),
        }
    }

    /// Selector::pseudoClass.
    pub fn pseudo_class(&self, mut negated: Option<&mut u64>) -> u64 {
        let Some(bs) = self.basic_selectors.last() else {
            return pseudo_class::UNSPECIFIED;
        };
        if bs.pseudos.is_empty() {
            return pseudo_class::UNSPECIFIED;
        }
        let mut pc = pseudo_class::UNKNOWN;
        let first = (!self.pseudo_element().is_empty()) as usize;
        for pseudo in &bs.pseudos[first.min(bs.pseudos.len())..] {
            if pseudo.type_ == pseudo_class::UNKNOWN {
                return pseudo_class::UNKNOWN;
            }
            if !pseudo.negated {
                pc |= pseudo.type_;
            } else if let Some(n) = negated.as_deref_mut() {
                *n |= pseudo.type_;
            }
        }
        pc
    }
}

/// StyleSheet::buildIndexes (qcssparser.cpp:2010-2058): each selector whose last basic selector
/// has an id goes to id_index, else one with an element name to name_index (lowercased when
/// case-insensitive), each as a one-selector rule with the original rule's index as order. The
/// rest stay in style_rules, one rule per original rule.
pub fn build_indexes(sheet: &mut StyleSheet, name_case_sensitivity: CaseSensitivity) {
    let mut universals = Vec::new();
    for (i, rule) in sheet.style_rules.iter().enumerate() {
        let mut universals_selectors = Vec::new();
        for selector in &rule.selectors {
            if selector.basic_selectors.is_empty() {
                continue;
            }

            if selector.basic_selectors[0].relation_to_next == Relation::NoRelation {
                if selector.basic_selectors.len() != 1 {
                    continue;
                }
            } else if selector.basic_selectors.len() <= 1 {
                continue;
            }

            let sel = selector.basic_selectors.last().unwrap();

            if !sel.ids.is_empty() {
                let nr = StyleRule { selectors: vec![selector.clone()], declarations: rule.declarations.clone(), order: i as i32 };
                sheet.id_index.entry(sel.ids[0].clone()).or_default().push(nr);
            } else if !sel.element_name.is_empty() {
                let nr = StyleRule { selectors: vec![selector.clone()], declarations: rule.declarations.clone(), order: i as i32 };
                let mut name = sel.element_name.clone();
                if name_case_sensitivity == CaseSensitivity::CaseInsensitive {
                    name = to_lower(&name);
                }
                sheet.name_index.entry(name).or_default().push(nr);
            } else {
                universals_selectors.push(selector.clone());
            }
        }
        if !universals_selectors.is_empty() {
            universals.push(StyleRule { selectors: universals_selectors, declarations: rule.declarations.clone(), order: i as i32 });
        }
    }
    sheet.style_rules = universals;
}

impl StyleSheet {
    /// StyleSheet::buildIndexes.
    pub fn build_indexes(&mut self, name_case_sensitivity: CaseSensitivity) {
        build_indexes(self, name_case_sensitivity)
    }
}

/// StyleSelector::NodePtr. QTextHtmlStyleSelector uses the node index, with 0 as the null node.
pub type NodePtr = usize;

/// The node callbacks of QCss::StyleSelector that QTextHtmlStyleSelector overrides. duplicateNode
/// and freeNode are no-ops for index nodes and are left out.
pub trait StyleSelector {
    fn node_names(&self, node: NodePtr) -> Vec<String>;
    /// A null QString (None) when the node has no such attribute; Some("") when it is empty.
    fn attribute_value(&self, node: NodePtr, a: &AttributeSelector) -> Option<String>;
    fn has_attributes(&self, node: NodePtr) -> bool;
    fn is_null_node(&self, node: NodePtr) -> bool;
    fn parent_node(&self, node: NodePtr) -> NodePtr;
    fn previous_sibling_node(&self, node: NodePtr) -> NodePtr;

    /// StyleSelector::nodeIds: a one-element list holding the "id" attribute (null when absent).
    fn node_ids(&self, node: NodePtr) -> Vec<Option<String>> {
        vec![self.attribute_value(
            node,
            &AttributeSelector { name: "id".into(), value: String::new(), value_match_criterium: ValueMatchType::NoMatch },
        )]
    }

    /// StyleSelector::nodeNameEquals: nodeNames(node).contains(nodeName, nameCaseSensitivity).
    fn node_name_equals(&self, node: NodePtr, node_name: &str, cs: CaseSensitivity) -> bool {
        let n = utf16(node_name);
        self.node_names(node).iter().any(|s| match cs {
            CaseSensitivity::CaseSensitive => s == node_name,
            CaseSensitivity::CaseInsensitive => eq_ci(&utf16(s), &n),
        })
    }
}

/// The data members of QCss::StyleSelector, with styleRulesForNode and declarationsForNode
/// taking the node callbacks as an argument.
#[derive(Clone, Debug)]
pub struct StyleSelectorState {
    pub style_sheets: Vec<StyleSheet>,
    pub medium: String,
    /// StyleSelector::nameCaseSensitivity. Qt's default is CaseSensitive;
    /// QTextHtmlStyleSelector sets CaseInsensitive.
    pub name_case_sensitivity: CaseSensitivity,
}

impl Default for StyleSelectorState {
    fn default() -> Self {
        StyleSelectorState { style_sheets: Vec::new(), medium: String::new(), name_case_sensitivity: CaseSensitivity::CaseSensitive }
    }
}

/// QStringList == QStringList, where a null QString equals an empty one.
fn ids_equal(ids: &[String], node_ids: &[Option<String>]) -> bool {
    ids.len() == node_ids.len() && ids.iter().zip(node_ids).all(|(a, b)| a.as_str() == b.as_deref().unwrap_or(""))
}

impl StyleSelectorState {
    /// StyleSelector::selectorMatches (qcssparser.cpp:2076-2134).
    pub fn selector_matches<S: StyleSelector + ?Sized>(&self, s: &S, selector: &Selector, node: NodePtr) -> bool {
        let bss = &selector.basic_selectors;
        if bss.is_empty() {
            return false;
        }

        if bss[0].relation_to_next == Relation::NoRelation {
            if bss.len() != 1 {
                return false;
            }
            return self.basic_selector_matches(s, &bss[0], node);
        }
        if bss.len() <= 1 {
            return false;
        }

        let mut i = bss.len() as isize - 1;
        let mut node = node;
        let mut matched;

        let mut sel = &bss[i as usize];
        loop {
            matched = self.basic_selector_matches(s, sel, node);
            if !matched {
                if i == bss.len() as isize - 1 {
                    // first element must always match!
                    break;
                }
                if sel.relation_to_next != Relation::MatchNextSelectorIfAncestor
                    && sel.relation_to_next != Relation::MatchNextSelectorIfIndirectAdjecent
                {
                    break;
                }
            }

            if matched
                || (sel.relation_to_next != Relation::MatchNextSelectorIfAncestor
                    && sel.relation_to_next != Relation::MatchNextSelectorIfIndirectAdjecent)
            {
                i -= 1;
            }

            if i < 0 {
                break;
            }

            sel = &bss[i as usize];
            if sel.relation_to_next == Relation::MatchNextSelectorIfAncestor || sel.relation_to_next == Relation::MatchNextSelectorIfParent {
                node = s.parent_node(node);
            } else if sel.relation_to_next == Relation::MatchNextSelectorIfDirectAdjecent
                || sel.relation_to_next == Relation::MatchNextSelectorIfIndirectAdjecent
            {
                node = s.previous_sibling_node(node);
            }
            if s.is_null_node(node) {
                matched = false;
                break;
            }
            if !(i >= 0
                && (matched
                    || sel.relation_to_next == Relation::MatchNextSelectorIfAncestor
                    || sel.relation_to_next == Relation::MatchNextSelectorIfIndirectAdjecent))
            {
                break;
            }
        }

        matched
    }

    /// StyleSelector::basicSelectorMatches (qcssparser.cpp:2136-2199).
    pub fn basic_selector_matches<S: StyleSelector + ?Sized>(&self, s: &S, sel: &BasicSelector, node: NodePtr) -> bool {
        if !sel.attribute_selectors.is_empty() {
            if !s.has_attributes(node) {
                return false;
            }

            for a in &sel.attribute_selectors {
                let Some(attr_value) = s.attribute_value(node, a) else {
                    return false;
                };

                match a.value_match_criterium {
                    ValueMatchType::NoMatch => {}
                    ValueMatchType::MatchEqual => {
                        if attr_value != a.value {
                            return false;
                        }
                    }
                    ValueMatchType::MatchIncludes => {
                        if !attr_value.split(' ').any(|t| t == a.value) {
                            return false;
                        }
                    }
                    ValueMatchType::MatchDashMatch => {
                        let dash_prefix = format!("{}-", a.value);
                        if attr_value != a.value && !attr_value.starts_with(&dash_prefix) {
                            return false;
                        }
                    }
                    ValueMatchType::MatchBeginsWith => {
                        if !attr_value.starts_with(&a.value) {
                            return false;
                        }
                    }
                    ValueMatchType::MatchEndsWith => {
                        if !attr_value.ends_with(&a.value) {
                            return false;
                        }
                    }
                    ValueMatchType::MatchContains => {
                        if !attr_value.contains(&a.value) {
                            return false;
                        }
                    }
                }
            }
        }

        if !sel.element_name.is_empty() && !s.node_name_equals(node, &sel.element_name, self.name_case_sensitivity) {
            return false;
        }

        if !sel.ids.is_empty() && !ids_equal(&sel.ids, &s.node_ids(node)) {
            return false;
        }

        true
    }

    /// StyleSelector::matchRule (qcssparser.cpp:2201-2224). A matched rule with several
    /// selectors gets the matching one appended, but keeps its first selector first.
    fn match_rule<S: StyleSelector + ?Sized>(
        &self,
        s: &S,
        node: NodePtr,
        rule: &StyleRule,
        origin: StyleSheetOrigin,
        depth: i32,
        weighted_rules: &mut Vec<(u64, StyleRule)>,
    ) {
        for selector in &rule.selectors {
            if self.selector_matches(s, selector, node) {
                let weight = (rule.order as i64 as u64)
                    .wrapping_add((selector.specificity() as i64 as u64).wrapping_mul(0x100000))
                    .wrapping_add(((origin as u32).wrapping_add(depth as u32) as u64).wrapping_mul(0x10000000000));
                let mut new_rule = rule.clone();
                if rule.selectors.len() > 1 {
                    new_rule.selectors.push(selector.clone());
                }
                // We might have rules with the same weight if they came from a rule with several
                // selectors
                weighted_rules.push((weight, new_rule));
            }
        }
    }

    /// StyleSelector::styleRulesForNode (qcssparser.cpp:2228-2280): the matching rules in
    /// ascending weight (origin + depth, then specificity, then order), equal weights in the
    /// order they matched (std::multimap keeps insertion order within a key).
    pub fn style_rules_for_node<S: StyleSelector + ?Sized>(&self, s: &S, node: NodePtr) -> Vec<StyleRule> {
        if self.style_sheets.is_empty() {
            return Vec::new();
        }

        let mut weighted_rules: Vec<(u64, StyleRule)> = Vec::new();

        //prune using indexed stylesheet
        for style_sheet in &self.style_sheets {
            for style_rule in &style_sheet.style_rules {
                self.match_rule(s, node, style_rule, style_sheet.origin, style_sheet.depth, &mut weighted_rules);
            }

            if !style_sheet.id_index.is_empty() {
                for key in s.node_ids(node) {
                    let key = key.unwrap_or_default();
                    if let Some(chain) = style_sheet.id_index.get(&key) {
                        for rule in chain.iter().rev() {
                            self.match_rule(s, node, rule, style_sheet.origin, style_sheet.depth, &mut weighted_rules);
                        }
                    }
                }
            }
            if !style_sheet.name_index.is_empty() {
                for mut name in s.node_names(node) {
                    if self.name_case_sensitivity == CaseSensitivity::CaseInsensitive {
                        name = to_lower(&name);
                    }
                    if let Some(chain) = style_sheet.name_index.get(&name) {
                        for rule in chain.iter().rev() {
                            self.match_rule(s, node, rule, style_sheet.origin, style_sheet.depth, &mut weighted_rules);
                        }
                    }
                }
            }
            if !self.medium.is_empty() {
                let medium = utf16(&self.medium);
                for media_rule in &style_sheet.media_rules {
                    if media_rule.media.iter().any(|m| eq_ci(&utf16(m), &medium)) {
                        for style_rule in &media_rule.style_rules {
                            self.match_rule(s, node, style_rule, style_sheet.origin, style_sheet.depth, &mut weighted_rules);
                        }
                    }
                }
            }
        }

        weighted_rules.sort_by_key(|(w, _)| *w);
        weighted_rules.into_iter().map(|(_, r)| r).collect()
    }

    /// StyleSelector::declarationsForNode (qcssparser.cpp:2284-2304): the declarations of the
    /// matching rules without a pseudo-element (or with `extra_pseudo` as theirs) whose
    /// pseudo-class is none or :enabled, judged by each rule's first selector.
    pub fn declarations_for_node<S: StyleSelector + ?Sized>(&self, s: &S, node: NodePtr, extra_pseudo: Option<&str>) -> Vec<Declaration> {
        let mut decls = Vec::new();
        let rules = self.style_rules_for_node(s, node);
        for style_rule in &rules {
            let selector = &style_rule.selectors[0];
            let pseudo_element = selector.pseudo_element();

            if let Some(extra) = extra_pseudo {
                if pseudo_element == extra {
                    decls.extend(style_rule.declarations.iter().cloned());
                    continue;
                }
            }

            if !pseudo_element.is_empty() {
                // skip rules with pseudo elements
                continue;
            }
            let pc = selector.pseudo_class(None);
            if pc == pseudo_class::ENABLED || pc == pseudo_class::UNSPECIFIED {
                decls.extend(style_rule.declarations.iter().cloned());
            }
        }
        decls
    }
}
