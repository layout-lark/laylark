//! Binding powers shared by the parser and the generated-source printer.

macro_rules! binary_ops {
    ($( $op:ident, $text:literal, $power:literal; )+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum BinaryOp { $( $op, )+ }

        impl BinaryOp {
            pub fn spelling(self) -> &'static str {
                match self { $( Self::$op => $text, )+ }
            }

            pub(crate) fn power(self) -> u8 {
                match self { $( Self::$op => $power, )+ }
            }

            pub(crate) fn from_spelling(text: &str) -> Option<Self> {
                match text { $( $text => Some(Self::$op), )+ _ => None }
            }
        }
    };
}

binary_ops! {
    Or, "or", 2;
    And, "and", 3;
    Eq, "==", 5;
    Ne, "!=", 5;
    Lt, "<", 5;
    Le, "<=", 5;
    Gt, ">", 5;
    Ge, ">=", 5;
    In, "in", 5;
    NotIn, "not in", 5;
    Is, "is", 5;
    IsNot, "is not", 5;
    BitOr, "|", 6;
    BitXor, "^", 7;
    BitAnd, "&", 8;
    ShiftLeft, "<<", 9;
    ShiftRight, ">>", 9;
    Add, "+", 10;
    Sub, "-", 10;
    Mul, "*", 11;
    Div, "/", 11;
    FloorDiv, "//", 11;
    Mod, "%", 11;
    Pow, "**", 13;
}

impl BinaryOp {
    pub(crate) fn left_min(self) -> u8 {
        let power = self.power();
        power + u8::from(power <= 5 || self == Self::Pow)
    }

    pub(crate) fn right_min(self) -> u8 {
        if self == Self::Pow { 12 } else { self.power() + 1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Plus,
    Minus,
    Invert,
    Not,
}

impl UnaryOp {
    pub fn spelling(self) -> &'static str {
        match self {
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Invert => "~",
            Self::Not => "not",
        }
    }

    pub(crate) fn power(self) -> u8 {
        if self == Self::Not { 4 } else { 12 }
    }
}
