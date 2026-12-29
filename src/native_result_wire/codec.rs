// SPDX-License-Identifier: AGPL-3.0-or-later
//! The builder canonical leaf traversal. Each node is a closed ordered array.

use core::convert::Infallible;

use crate::json_object::builder::{self, Failure, Parser};
use crate::value_traversal::{Traversal, Worklist};

pub(super) use builder::LeasedString as Text;
pub(super) type Input<'a, 'f, 'p> = Parser<'a, 'f, 'p, Infallible>;
pub(super) enum Fault {
    Invalid,
    Access(crate::OperationError<Infallible>),
    Stopped(crate::Stop),
}

impl From<Failure<Infallible>> for Fault {
    fn from(failure: Failure<Infallible>) -> Self {
        match failure {
            Failure::Invalid => Self::Invalid,
            Failure::Access(error) => Self::Access(error),
        }
    }
}

impl From<crate::OperationError<Infallible>> for Fault {
    fn from(error: crate::OperationError<Infallible>) -> Self {
        Self::Access(error)
    }
}
pub(super) type Result<T> = core::result::Result<T, Fault>;
pub(super) type List<T> = Worklist<T>;

pub(super) struct Output<'f, 'p> {
    pub(super) text: Text,
    pub(super) traversal: &'f mut Traversal<'p, Infallible>,
    pub(super) bounds: &'f crate::Bounds,
}

impl Output<'_, '_> {
    pub(super) fn raw(&mut self, text: &str) -> Result<()> {
        self.admit_append(u128::from(crate::length_amount(text.len())))?;
        Ok(builder::append(&mut self.text, text, self.traversal)?)
    }

    pub(super) fn string(&mut self, text: &str) -> Result<()> {
        let bytes = builder::quoted_bytes(text, self.traversal)?;
        self.admit_append(bytes)?;
        Ok(builder::quote(&mut self.text, text, self.traversal)?)
    }

    fn admit_append(&self, bytes: u128) -> Result<()> {
        let total = u128::from(crate::length_amount(self.text.len())) + bytes;
        self.bounds
            .check_needed(
                crate::LimitKind::TextInputBytes,
                crate::Needed::from_size(total),
            )
            .map_err(Fault::Stopped)
    }
}

pub(super) fn expect(input: &mut Input<'_, '_, '_>, byte: u8) -> Result<()> {
    if input.take()? == byte {
        Ok(())
    } else {
        Err(Fault::Invalid)
    }
}

pub(super) trait Wire: Sized {
    fn write(&self, output: &mut Output<'_, '_>) -> Result<()>;
    fn read(input: &mut Input<'_, '_, '_>) -> Result<Self>;
}

impl Wire for Text {
    fn write(&self, output: &mut Output<'_, '_>) -> Result<()> {
        output.string(self)
    }

    fn read(input: &mut Input<'_, '_, '_>) -> Result<Self> {
        Ok(input.string()?)
    }
}

impl<T: Wire> Wire for Worklist<T> {
    fn write(&self, output: &mut Output<'_, '_>) -> Result<()> {
        output.raw("[")?;
        for (index, item) in self.iter().enumerate() {
            if index != 0 {
                output.raw(",")?;
            }
            item.write(output)?;
        }
        output.raw("]")
    }

    fn read(input: &mut Input<'_, '_, '_>) -> Result<Self> {
        let mut list = Self::new();
        expect(input, b'[')?;
        if input.peek()? == Some(b']') {
            expect(input, b']')?;
            return Ok(list);
        }
        loop {
            let item = T::read(input)?;
            input.traversal.push_pending(&mut list, item)?;
            match input.take()? {
                b',' => {}
                b']' => return Ok(list),
                _ => return Err(Fault::Invalid),
            }
        }
    }
}

// Declare each record once for the writer and reader. The array's exact arity
// and member order are determined by the field list.
macro_rules! wire_record {
    ($visibility:vis struct $wire:ident { $first:ident: $head:ty $(, $field:ident: $body:ty)* $(,)? }) => {
        $visibility struct $wire { $first: $head, $($field: $body,)* }

        impl $crate::native_result_wire::codec::Wire for $wire {
            fn write(&self, output: &mut $crate::native_result_wire::codec::Output<'_, '_>) -> $crate::native_result_wire::codec::Result<()> {
                output.raw("[")?;
                $crate::native_result_wire::codec::Wire::write(&self.$first, output)?;
                $(
                    output.raw(",")?;
                    $crate::native_result_wire::codec::Wire::write(&self.$field, output)?;
                )*
                output.raw("]")
            }

            fn read(input: &mut $crate::native_result_wire::codec::Input<'_, '_, '_>) -> $crate::native_result_wire::codec::Result<Self> {
                use $crate::native_result_wire::codec::{expect, Wire};
                expect(input, b'[')?;
                let $first = <$head as Wire>::read(input)?;
                $(
                    expect(input, b',')?;
                    let $field = <$body as Wire>::read(input)?;
                )*
                expect(input, b']')?;
                Ok(Self { $first, $($field,)* })
            }
        }
    };
}

// Closed variants use [tag, fields…]. Reading the tag selects exactly one
// field schema before decoding any of its data and requires the closing byte.
macro_rules! wire_enum {
    ($visibility:vis enum $wire:ident { $($variant:ident $( { $($field:ident: $item:ty),+ $(,)? } )?),+ $(,)? }) => {
        $visibility enum $wire { $($variant $( { $($field: $item),+ } )?),+ }

        impl $crate::native_result_wire::codec::Wire for $wire {
            fn write(&self, output: &mut $crate::native_result_wire::codec::Output<'_, '_>) -> $crate::native_result_wire::codec::Result<()> {
                output.raw("[")?;
                match self {
                    $(Self::$variant $( { $($field),+ } )? => {
                        output.string(stringify!($variant))?;
                        $($(output.raw(",")?;
                        $crate::native_result_wire::codec::Wire::write($field, output)?;)+)?
                    })+
                }
                output.raw("]")
            }

            fn read(input: &mut $crate::native_result_wire::codec::Input<'_, '_, '_>) -> $crate::native_result_wire::codec::Result<Self> {
                use $crate::native_result_wire::codec::expect;
                expect(input, b'[')?;
                let tag = input.string()?;
                let detail = match &*tag {
                    $(stringify!($variant) => {
                        $($(
                            expect(input, b',')?;
                            let $field = <$item as $crate::native_result_wire::codec::Wire>::read(input)?;
                        )+)?
                        Self::$variant $( { $($field),+ } )?
                    })+
                    _ => return Err($crate::native_result_wire::codec::Fault::Invalid),
                };
                expect(input, b']')?;
                Ok(detail)
            }
        }
    };
}
