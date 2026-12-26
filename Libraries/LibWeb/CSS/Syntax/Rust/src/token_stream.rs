/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ops::{Deref, DerefMut};

use super::component_value::{ComponentKind, ComponentValue};
use crate::css_tokenizer::{ParserSource, ParserTokenKind, SourcePosition};

/// What a stream reads past its end.
static END_OF_FILE: ComponentValue = ComponentValue {
    kind: ComponentKind::Token(ParserTokenKind::EndOfFile),
    original_source_text: ParserSource::Empty,
    opening_source_length: 0,
    closing_source_length: 0,
    start_position: SourcePosition { line: 0, column: 0 },
    end_position: SourcePosition { line: 0, column: 0 },
};

#[derive(Clone)]
pub struct TokenStream<'a> {
    pub values: &'a [ComponentValue],
    pub position: usize,
}

impl<'a> TokenStream<'a> {
    #[inline]
    pub fn new(values: &'a [ComponentValue]) -> Self {
        Self { values, position: 0 }
    }

    // https://drafts.csswg.org/css-syntax-3/#token-stream-next-token
    #[inline]
    pub fn next_token(&self) -> &'a ComponentValue {
        self.values.get(self.position).unwrap_or(&END_OF_FILE)
    }

    // https://drafts.csswg.org/css-syntax-3/#token-stream-consume-a-token
    #[inline]
    pub fn consume_a_token(&mut self) -> &'a ComponentValue {
        let position = self.position;
        self.position += 1;
        self.values.get(position).unwrap_or(&END_OF_FILE)
    }

    // https://drafts.csswg.org/css-syntax-3/#token-stream-discard-a-token
    #[inline]
    pub fn discard_a_token(&mut self) {
        if self.has_next_token() {
            self.position += 1;
        }
    }

    // https://drafts.csswg.org/css-syntax-3/#token-stream-discard-whitespace
    #[inline]
    pub fn discard_whitespace(&mut self) {
        while self.next_token().is_whitespace() {
            self.discard_a_token();
        }
    }

    #[inline]
    pub fn has_next_token(&self) -> bool {
        !self.is_empty()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.next_token().is(&crate::css_tokenizer::ParserTokenKind::EndOfFile)
    }

    #[inline]
    pub fn begin_transaction(&mut self) -> StateTransaction<'_, 'a> {
        StateTransaction {
            saved_position: self.position,
            stream: self,
            committed: false,
        }
    }

    #[inline]
    pub fn current_index(&self) -> usize {
        self.position
    }

    #[inline]
    pub fn tokens_since(&self, start: usize) -> &'a [ComponentValue] {
        let end = self.position.min(self.values.len());
        if start > end {
            return &[];
        }
        &self.values[start..end]
    }
}

pub struct StateTransaction<'stream, 'values> {
    stream: &'stream mut TokenStream<'values>,
    saved_position: usize,
    committed: bool,
}

impl StateTransaction<'_, '_> {
    #[inline]
    pub fn commit(&mut self) {
        self.committed = true;
    }
}

impl<'values> Deref for StateTransaction<'_, 'values> {
    type Target = TokenStream<'values>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.stream
    }
}

impl DerefMut for StateTransaction<'_, '_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.stream
    }
}

impl Drop for StateTransaction<'_, '_> {
    #[inline]
    fn drop(&mut self) {
        if !self.committed {
            self.stream.position = self.saved_position;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TokenStream;
    use crate::component_value::consume_a_list_of_component_values;
    use crate::css_tokenizer::{ParserString, ParserTokenKind, tokenize_for_parser};

    #[inline]
    fn values(input: &str) -> Vec<crate::component_value::ComponentValue> {
        consume_a_list_of_component_values(tokenize_for_parser(input.as_bytes())).unwrap()
    }

    #[test]
    fn uncommitted_transaction_rewinds_on_drop() {
        let values = values(" one two");
        let mut stream = TokenStream::new(&values);
        stream.discard_whitespace();
        let start = stream.current_index();
        {
            let mut transaction = stream.begin_transaction();
            transaction.consume_a_token();
            transaction.discard_whitespace();
            assert!(
                transaction
                    .next_token()
                    .is(&ParserTokenKind::Ident(ParserString::Owned(Box::new([]))))
            );
        }
        assert_eq!(stream.current_index(), start);
    }

    #[test]
    #[inline]
    fn committed_transaction_keeps_position() {
        let values = values("one two");
        let mut stream = TokenStream::new(&values);
        {
            let mut transaction = stream.begin_transaction();
            transaction.discard_a_token();
            transaction.discard_whitespace();
            transaction.commit();
        }
        assert_eq!(stream.tokens_since(0).len(), 2);
    }
}
