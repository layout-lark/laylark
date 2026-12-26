//! Explicit v2 construction. Type handles share expression IDs and printer ranges.
use super::{BuildError, BuildExpr, Built, Expression, FragmentBuilder};
use crate::{BinaryOp, Cst, NumberLiteral};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildType(pub(super) BuildExpr);

impl BuildType {
    /// Also usable to call a typed constructor or print an annotation fragment.
    pub fn expression(self) -> BuildExpr {
        self.0
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ContainerType<'a> {
    List(BuildType),
    Set(BuildType),
    Dict(BuildType, BuildType),
    Tuple(&'a [BuildType]),
    VariadicTuple(BuildType),
}

impl FragmentBuilder {
    /// Regenerate a token under the builder's numeric budget, preserving its kind.
    pub fn number_literal(&mut self, literal: NumberLiteral, cst: &Cst) -> Built<BuildExpr> {
        let value = literal
            .value(cst, self.limits.number_bits.into())
            .map_err(|_| BuildError::Limit("number bits"))?;
        if literal.is_int_literal(cst) { self.int(&value) } else { self.num(&value) }
    }

    /// A builtin, None or a dotted class name. Every component is validated.
    pub fn type_name(&mut self, path: &str) -> Built<BuildType> {
        if path == "None" {
            return self.none().map(BuildType);
        }
        let mut parts = path.split('.');
        let mut expr = self.name(parts.next().unwrap_or_default())?;
        for part in parts {
            expr = self.attribute(expr, part)?;
        }
        Ok(BuildType(expr))
    }

    pub fn union_type(&mut self, left: BuildType, right: BuildType) -> Built<BuildType> {
        self.binary(BinaryOp::BitOr, left.0, right.0).map(BuildType)
    }

    pub fn container_type(&mut self, ty: ContainerType<'_>) -> Built<BuildType> {
        use ContainerType::*;
        let (name, args, variadic): (_, &[BuildType], _) = match ty {
            List(ref x) => ("list", std::slice::from_ref(x), false),
            Set(ref x) => ("set", std::slice::from_ref(x), false),
            Dict(k, v) => return self.generic("dict", &[k, v], false),
            Tuple(items) => ("tuple", items, false),
            VariadicTuple(ref x) => ("tuple", std::slice::from_ref(x), true),
        };
        self.generic(name, args, variadic)
    }

    fn generic(
        &mut self,
        name: &'static str,
        args: &[BuildType],
        variadic: bool,
    ) -> Built<BuildType> {
        for arg in args {
            self.expr(arg.0)?;
        }
        self.expression(args.len().saturating_mul(4), || {
            Expression::Generic(name, args.iter().map(|t| t.0).collect(), variadic)
        })
        .map(BuildType)
    }
}
