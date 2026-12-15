//! The derive macro for [`xlsx_intact::Row`](https://docs.rs/xlsx-intact).
//!
//! Use it through `xlsx-intact`, which re-exports it and documents its
//! attributes. It parses the few tokens it needs itself and so depends on
//! nothing.
#![forbid(unsafe_code)]

use proc_macro::{Delimiter, Group, Ident, Spacing, Span, TokenStream, TokenTree};

/// Implements `xlsx_intact::Row` for a struct with named fields.
#[proc_macro_derive(Row, attributes(row))]
pub fn derive_row(input: TokenStream) -> TokenStream {
    expand(input).unwrap_or_else(|(span, message)| {
        at(span, &format!("::core::compile_error! {{ {message:?} }}"))
    })
}

type Failure = (Span, String);

fn fail<T>(span: Span, message: impl Into<String>) -> Result<T, Failure> {
    Err((span, message.into()))
}

/// Parses generated code and gives every token `span`, so that a type error
/// points at the field it is about.
fn at(span: Span, code: &str) -> TokenStream {
    fn respan(tokens: TokenStream, span: Span) -> TokenStream {
        tokens
            .into_iter()
            .map(|mut t| {
                if let TokenTree::Group(g) = &t {
                    t = Group::new(g.delimiter(), respan(g.stream(), span)).into();
                }
                t.set_span(span);
                t
            })
            .collect()
    }
    respan(code.parse().unwrap_or_default(), span)
}

fn group(delimiter: Delimiter, tokens: TokenStream) -> TokenStream {
    TokenTree::from(Group::new(delimiter, tokens)).into()
}

struct Field {
    name: Ident,
    /// The title as a string literal.
    title: String,
    key: bool,
    default: bool,
    read_only: bool,
    skip: bool,
}

fn expand(input: TokenStream) -> Result<TokenStream, Failure> {
    let (name, fields) = parse_struct(input)?;
    let mut key = None;
    let mut count = 0usize;
    let (mut columns, mut reads, mut writes) =
        (TokenStream::new(), TokenStream::new(), TokenStream::new());
    for f in &fields {
        let (field, span) = (&f.name, f.name.span());
        if f.skip {
            reads.extend(at(
                span,
                &format!("{field}: ::core::default::Default::default(),"),
            ));
            continue;
        }
        if f.key && key.replace(count).is_some() {
            return fail(span, "only one field can be the key");
        }
        columns.extend(at(
            span,
            &format!(
                "::xlsx_intact::RowColumn {{ title: {}, optional: {}, read_only: {} }},",
                f.title, f.default, f.read_only
            ),
        ));
        let get = if f.default { "get_or_default" } else { "get" };
        reads.extend(at(span, &format!("{field}: cells.{get}({count}usize)?,")));
        writes.extend(at(
            span,
            &format!("<Self as ::xlsx_intact::Row>::COLUMNS[{count}usize].write(&self.{field})?,"),
        ));
        count += 1;
    }
    if count == 0 {
        return fail(name.span(), "Row needs at least one field with a column");
    }
    let key = key.map_or("::core::option::Option::None".to_owned(), |k| {
        format!("::core::option::Option::Some({k}usize)")
    });

    let here = Span::call_site();
    let mut body = at(
        here,
        "const COLUMNS: &'static [::xlsx_intact::RowColumn] = &",
    );
    body.extend(group(Delimiter::Bracket, columns));
    body.extend(at(
        here,
        &format!(
            "; const KEY: ::core::option::Option<usize> = {key};
             fn from_cells(cells: &::xlsx_intact::RowCells<'_>) -> ::xlsx_intact::Result<Self>"
        ),
    ));
    let mut value = at(here, "Self");
    value.extend(group(Delimiter::Brace, reads));
    body.extend(ok_block(value));
    body.extend(at(
        here,
        "fn to_cells(&self)
             -> ::xlsx_intact::Result<::std::vec::Vec<::xlsx_intact::CellValue>>",
    ));
    let mut list = at(here, "::std::vec!");
    list.extend(group(Delimiter::Bracket, writes));
    body.extend(ok_block(list));

    let mut out = at(here, "#[automatically_derived] impl ::xlsx_intact::Row for");
    out.extend([TokenTree::from(name)]);
    out.extend(group(Delimiter::Brace, body));
    Ok(out)
}

/// `{ Ok(value) }`
fn ok_block(value: TokenStream) -> TokenStream {
    let mut ok = at(Span::call_site(), "::core::result::Result::Ok");
    ok.extend(group(Delimiter::Parenthesis, value));
    group(Delimiter::Brace, ok)
}

/// Whether `t` is the punctuation `c`.
fn is(t: Option<&TokenTree>, c: char) -> bool {
    matches!(t, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

/// The name of the struct and its fields.
fn parse_struct(input: TokenStream) -> Result<(Ident, Vec<Field>), Failure> {
    const ONLY: &str = "Row can be derived for structs with named fields only";
    let mut tokens = input.into_iter();
    // Attributes and visibility come first; neither holds `struct` at the
    // top level.
    let keyword = tokens.find_map(|t| match t {
        TokenTree::Ident(i) if matches!(i.to_string().as_str(), "struct" | "enum" | "union") => {
            Some(i)
        }
        _ => None,
    });
    let Some(keyword) = keyword.filter(|k| k.to_string() == "struct") else {
        return fail(Span::call_site(), ONLY);
    };
    let Some(TokenTree::Ident(name)) = tokens.next() else {
        return fail(keyword.span(), ONLY);
    };
    match tokens.next() {
        Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => {
            Ok((name, parse_fields(g.stream())?))
        }
        Some(TokenTree::Punct(p)) if p.as_char() == '<' => fail(
            p.span(),
            "Row cannot be derived for structs with type parameters or lifetimes",
        ),
        _ => fail(name.span(), ONLY),
    }
}

fn parse_fields(body: TokenStream) -> Result<Vec<Field>, Failure> {
    let mut tokens = body.into_iter().peekable();
    let mut fields = Vec::new();
    while tokens.peek().is_some() {
        let mut attributes = Vec::new();
        while is(tokens.peek(), '#') {
            tokens.next();
            if let Some(TokenTree::Group(g)) = tokens.next() {
                attributes.push(g.stream());
            }
        }
        // `pub`, `pub(crate)`
        if matches!(tokens.peek(), Some(TokenTree::Ident(i)) if i.to_string() == "pub") {
            tokens.next();
            if matches!(tokens.peek(), Some(TokenTree::Group(_))) {
                tokens.next();
            }
        }
        let Some(TokenTree::Ident(name)) = tokens.next() else {
            return fail(Span::call_site(), "expected a field name");
        };
        // The type goes up to a comma outside `<...>`. The `>` of `->` does
        // not close anything.
        let (mut depth, mut arrow) = (0usize, false);
        for t in tokens.by_ref() {
            let TokenTree::Punct(p) = &t else {
                arrow = false;
                continue;
            };
            match p.as_char() {
                ',' if depth == 0 => break,
                '<' => depth += 1,
                '>' if !arrow => depth = depth.saturating_sub(1),
                _ => {}
            }
            arrow = p.as_char() == '-' && p.spacing() == Spacing::Joint;
        }
        fields.push(parse_attributes(name, attributes)?);
    }
    Ok(fields)
}

fn parse_attributes(name: Ident, attributes: Vec<TokenStream>) -> Result<Field, Failure> {
    let span = name.span();
    let text = name.to_string();
    let mut field = Field {
        title: format!("{:?}", text.strip_prefix("r#").unwrap_or(&text)),
        name,
        key: false,
        default: false,
        read_only: false,
        skip: false,
    };
    let mut renamed = false;
    for attribute in attributes {
        let mut tokens = attribute.into_iter();
        match tokens.next() {
            Some(TokenTree::Ident(i)) if i.to_string() == "row" => {}
            _ => continue,
        }
        let Some(TokenTree::Group(list)) = tokens.next() else {
            return fail(span, "expected #[row(...)]");
        };
        let mut items = list.stream().into_iter();
        while let Some(item) = items.next() {
            let at = item.span();
            match item.to_string().as_str() {
                "key" => field.key = true,
                "default" => field.default = true,
                "read_only" => field.read_only = true,
                "skip" => field.skip = true,
                "rename" => {
                    let eq = items.next();
                    match items.next() {
                        Some(TokenTree::Literal(l))
                            if is(eq.as_ref(), '=') && l.to_string().starts_with(['"', 'r']) =>
                        {
                            field.title = l.to_string();
                        }
                        _ => return fail(at, "expected rename = \"column title\""),
                    }
                    renamed = true;
                }
                other => {
                    return fail(
                        at,
                        format!(
                            "unknown attribute `{other}`; \
                             expected rename, key, default, read_only or skip"
                        ),
                    );
                }
            }
            match items.next() {
                None => break,
                t if is(t.as_ref(), ',') => {}
                Some(t) => return fail(t.span(), "expected a comma"),
            }
        }
    }
    if field.skip && (field.key || field.default || field.read_only || renamed) {
        return fail(span, "a skipped field has no column for other attributes");
    }
    if field.key && (field.default || field.read_only) {
        return fail(span, "the key column cannot be `default` or `read_only`");
    }
    Ok(field)
}
