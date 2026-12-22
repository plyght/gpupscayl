use crate::Config;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
};
use syn::{
    Attribute, Expr, Fields, File, GenericArgument, Ident, ImplItem, ImplItemConst, Item, ItemEnum,
    ItemStruct, Lit, PathArguments, Type, Visibility,
};

#[derive(Default)]
struct Layout<'a> {
    types: HashMap<String, Option<&'a Item>>,
    constants: BTreeMap<String, Vec<&'a ImplItemConst>>,
    names: HashMap<String, Option<String>>,
    enums: BTreeMap<String, String>,
    body: String,
}

pub(super) fn generate(config: &Config, files: &[File]) -> Result<String> {
    ensure!(
        config.no_includes && config.enumeration.prefix_with_name,
        "GPUI Metal requires prefixed enums and no includes"
    );
    ensure!(!config.export.include.is_empty(), "Missing Metal exports");
    let guard = config
        .include_guard
        .as_deref()
        .context("Missing Metal include guard")?;
    syn::parse_str::<Ident>(guard)?;
    let mut output = format!("#ifndef {guard}\n#define {guard}\n");
    let mut layout = Layout::default();
    for item in files.iter().flat_map(|file| &file.items) {
        match item {
            Item::Const(c) if matches!(c.vis, Visibility::Public(_)) => {
                if let Expr::Lit(value) = c.expr.as_ref()
                    && let Lit::Int(n) = &value.lit
                {
                    writeln!(output, "#define {} {}", c.ident, n.base10_digits())?;
                }
            }
            Item::Impl(block) if block.trait_.is_none() => {
                for member in &block.items {
                    if let ImplItem::Const(c) = member
                        && matches!(c.vis, Visibility::Public(_))
                    {
                        let name = simple_ident(&block.self_ty)?;
                        layout.constants.entry(name).or_default().push(c);
                    }
                }
            }
            _ => {
                let name = match item {
                    Item::Struct(s) => &s.ident,
                    Item::Enum(e) => &e.ident,
                    Item::Type(t) => &t.ident,
                    _ => continue,
                };
                layout
                    .types
                    .entry(name.to_string())
                    .and_modify(|found| *found = None)
                    .or_insert(Some(item));
            }
        }
    }
    for name in &config.export.include {
        match layout.types.get(name) {
            Some(Some(Item::Struct(s))) if !s.generics.params.is_empty() => continue,
            None if name == "Uniforms" => continue,
            _ => layout.emit(name, None)?,
        };
    }
    for declaration in layout.enums.values() {
        output.push_str(declaration);
    }
    for name in layout.constants.keys() {
        if let Some(Some(Item::Struct(s))) = layout.types.get(name)
            && !s.attrs.iter().any(|a| a.path().is_ident("repr"))
        {
            writeln!(output, "typedef struct {name} {name};")?;
        }
    }
    output.push_str(&layout.body);
    output.push_str("#endif\n");
    Ok(output)
}

fn repr(attrs: &[Attribute]) -> Result<Ident> {
    let mut layouts = attrs.iter().filter(|a| a.path().is_ident("repr"));
    let first = layouts
        .next()
        .context("Expected an explicit Metal memory layout")?;
    ensure!(
        layouts.next().is_none(),
        "Multiple representation attributes"
    );
    first
        .parse_args::<Ident>()
        .context("Unsupported Metal representation")
}

fn unconditional(attrs: &[Attribute]) -> Result<()> {
    ensure!(
        !attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr")),
        "Conditional Metal fields are unsupported"
    );
    Ok(())
}

fn simple_ident(ty: &Type) -> Result<String> {
    if let Type::Path(path) = ty
        && let Some(ident) = path.path.get_ident()
    {
        return Ok(ident.to_string());
    }
    bail!("Expected a single Metal type name")
}

fn integer(expr: &Expr) -> Result<u32> {
    if let Expr::Lit(value) = expr
        && let Lit::Int(n) = &value.lit
    {
        return Ok(n.base10_parse()?);
    }
    bail!("Expected an unsigned integer literal")
}

fn scalar(owner: &str, expr: &Expr) -> Result<String> {
    let Expr::Call(call) = expr else {
        bail!("Expected a transparent constructor")
    };
    ensure!(
        call.args.len() == 1
            && matches!(&*call.func, Expr::Path(path)
        if path.path.is_ident(owner) || path.path.is_ident("Self")),
        "Invalid {owner} constant"
    );
    match &call.args[0] {
        Expr::Lit(value) => match &value.lit {
            Lit::Int(n) => Ok(n.base10_digits().to_owned()),
            Lit::Float(n) => Ok(n.base10_digits().to_owned()),
            _ => bail!("Expected a numeric constant"),
        },
        Expr::Path(path) if path.path.segments.len() == 2 => {
            let ty = &path.path.segments[0].ident;
            let bound = &path.path.segments[1].ident;
            if ty == "u32" && bound == "MAX" {
                Ok("UINT32_MAX".into())
            } else if ty == "f32" && (bound == "MAX" || bound == "MIN") {
                Ok(format!("f32_{bound}"))
            } else {
                bail!("Unknown numeric bound {ty}::{bound}")
            }
        }
        _ => bail!("Unsupported Metal constant"),
    }
}

fn enumeration(item: &ItemEnum) -> Result<String> {
    let name = &item.ident;
    ensure!(repr(&item.attrs)? == "C", "Expected a C enum for {name}");
    let mut result = format!("typedef enum {name} {{\n");
    for variant in &item.variants {
        unconditional(&variant.attrs)?;
        ensure!(
            matches!(variant.fields, Fields::Unit),
            "Unsupported payload on {name}"
        );
        let (_, expr) = variant
            .discriminant
            .as_ref()
            .context("Expected a Metal slot number")?;
        writeln!(result, "  {name}_{} = {},", variant.ident, integer(expr)?)?;
    }
    writeln!(result, "}} {name};")?;
    Ok(result)
}

impl Layout<'_> {
    fn resolve(&mut self, ty: &Type, parameter: Option<(&Ident, &str)>) -> Result<String> {
        let substitute = |name: String| match parameter {
            Some((param, value)) if param == &name => value.to_owned(),
            _ => name,
        };
        let Type::Path(path) = ty else {
            bail!("Unsupported Metal field type")
        };
        ensure!(
            path.qself.is_none() && path.path.segments.len() == 1,
            "Expected a local Metal type"
        );
        let segment = &path.path.segments[0];
        let name = substitute(segment.ident.to_string());
        let argument = match &segment.arguments {
            PathArguments::None => None,
            PathArguments::AngleBracketed(args) if args.args.len() == 1 => {
                let GenericArgument::Type(arg) = &args.args[0] else {
                    bail!("Expected a type argument")
                };
                Some(substitute(simple_ident(arg)?))
            }
            _ => bail!("Unsupported Metal type parameters on {name}"),
        };
        self.emit(&name, argument.as_deref())
    }

    fn emit(&mut self, name: &str, arg: Option<&str>) -> Result<String> {
        match name {
            "f32" => return Ok("float".to_owned()),
            "u32" => return Ok("uint32_t".to_owned()),
            "i32" => return Ok("int32_t".to_owned()),
            _ => {}
        }
        let symbol = match arg {
            Some(arg) => format!("{name}_{arg}"),
            None => name.to_owned(),
        };
        if let Some(previous) = self.names.get(&symbol) {
            return previous
                .clone()
                .with_context(|| format!("Recursive Metal type {symbol}"));
        }
        self.names.insert(symbol.clone(), None);
        let item = self
            .types
            .get(name)
            .with_context(|| format!("Unknown Metal type {name}"))?
            .with_context(|| format!("Ambiguous Metal type {name}"))?;
        let spelling = match item {
            Item::Enum(e) => {
                self.enums.insert(symbol.clone(), enumeration(e)?);
                format!("enum {symbol}")
            }
            Item::Type(t) => {
                ensure!(t.generics.params.is_empty(), "Generic alias {name}");
                let underlying = self.resolve(&t.ty, None)?;
                writeln!(self.body, "typedef {underlying} {symbol};")?;
                symbol.clone()
            }
            Item::Struct(s) => self
                .structure(s, &symbol, arg)
                .with_context(|| format!("Cannot emit Metal layout for {symbol}"))?,
            _ => bail!("Unsupported declaration {name}"),
        };
        self.names.insert(symbol, Some(spelling.clone()));
        Ok(spelling)
    }

    fn structure(&mut self, item: &ItemStruct, symbol: &str, arg: Option<&str>) -> Result<String> {
        let layout = repr(&item.attrs)?;
        ensure!(!item.fields.is_empty(), "Empty Metal struct");
        for field in &item.fields {
            unconditional(&field.attrs)?;
        }
        let parameter = match (item.generics.params.len(), arg) {
            (0, None) => None,
            (1, Some(value)) => {
                let param = item
                    .generics
                    .type_params()
                    .next()
                    .context("Expected a type parameter")?;
                Some((&param.ident, value))
            }
            _ => bail!("Unexpected Metal type arguments"),
        };
        if layout == "transparent" {
            ensure!(item.fields.len() == 1, "Expected a newtype");
            let field = item
                .fields
                .iter()
                .next()
                .context("Missing transparent field")?;
            let underlying = self.resolve(&field.ty, parameter)?;
            writeln!(self.body, "typedef {underlying} {symbol};")?;
            for c in self.constants.get(symbol).into_iter().flatten() {
                writeln!(
                    self.body,
                    "#define {symbol}_{} {}",
                    c.ident,
                    scalar(symbol, &c.expr)?
                )?;
            }
            return Ok(symbol.to_owned());
        }
        ensure!(layout == "C", "Unsupported Metal representation {layout}");
        let mut definition = format!("typedef struct {symbol} {{\n");
        for (index, field) in item.fields.iter().enumerate() {
            let mut member = field
                .ident
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("_{index}"));
            let mut ty = &field.ty;
            while let Type::Array(array) = ty {
                let len = integer(&array.len)?;
                ensure!(len != 0, "Empty Metal array");
                write!(member, "[{len}]")?;
                ty = &array.elem;
            }
            let spelling = self
                .resolve(ty, parameter)
                .with_context(|| format!("Invalid field {symbol}.{member}"))?;
            writeln!(definition, "  {spelling} {member};")?;
        }
        writeln!(definition, "}} {symbol};")?;
        self.body.push_str(&definition);
        Ok(format!("struct {symbol}"))
    }
}
