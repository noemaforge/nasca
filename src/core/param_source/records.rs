use crate::core::fragment::ParameterLocation;

/// The languages whose lookups are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// Rust.
    Rust,
    /// Go.
    Go,
    /// JavaScript and TypeScript.
    JavaScript,
    /// Python.
    Python,
    /// Java.
    Java,
    /// Kotlin and Scala.
    Kotlin,
    /// C#.
    Csharp,
    /// PHP.
    Php,
    /// Ruby.
    Ruby,
    /// Blood, with its `pkg/http`.
    Blood,
}

impl Syntax {
    /// Whether a line end can end a statement.
    pub(super) const fn newline_ends(self) -> bool {
        matches!(
            self,
            Self::Go | Self::JavaScript | Self::Python | Self::Ruby | Self::Kotlin | Self::Blood
        )
    }

    /// Whether `a ? b : c` is a conditional.
    pub(super) const fn has_conditional(self) -> bool {
        matches!(
            self,
            Self::JavaScript | Self::Java | Self::Csharp | Self::Php | Self::Ruby
        )
    }
}

/// A token before statements and binders are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Raw<'a> {
    Word(&'a str),
    Literal(&'a str),
    Scope,
    /// `=` or `:=`.
    Assign,
    Colon,
    /// The `?` of a conditional.
    Question,
    Opener(u64),
    Closer(u64),
    Comma,
    Semicolon,
    Newline,
    /// The arguments of a generic type.
    Generic(&'a str),
    Symbol,
    /// `@`, `!`, `~`, or an attribute's `[`, which can start a statement.
    Prefix,
}

/// A place where parameters of one location can be read by key.
pub(super) struct Record {
    /// Its tokens, as words, `.`, `()` and `_` for any one word.
    pub(super) opening: &'static str,
    pub(super) locations: &'static [ParameterLocation],
}

pub(super) const QUERY: &[ParameterLocation] = &[ParameterLocation::Query];
pub(super) const PATH: &[ParameterLocation] = &[ParameterLocation::Path];
pub(super) const HEADER: &[ParameterLocation] = &[ParameterLocation::Header];
pub(super) const COOKIE: &[ParameterLocation] = &[ParameterLocation::Cookie];
pub(super) const QUERY_OR_PATH: &[ParameterLocation] =
    &[ParameterLocation::Query, ParameterLocation::Path];

pub(super) const fn record(
    opening: &'static str,
    locations: &'static [ParameterLocation],
) -> Record {
    Record { opening, locations }
}

/// The records that the request offers, read by member, index or [`getters`].
pub(super) fn records(syntax: Syntax) -> &'static [Record] {
    match syntax {
        Syntax::Go => {
            const {
                &[
                    record("URL . Query ( )", QUERY),
                    record("Vars ( _ )", PATH),
                    record("r . Header", HEADER),
                    record("req . Header", HEADER),
                    record("request . Header", HEADER),
                ]
            }
        }
        Syntax::JavaScript => {
            const {
                &[
                    record("req . query", QUERY),
                    record("request . query", QUERY),
                    record("ctx . query", QUERY),
                    record("searchParams", QUERY),
                    record("req . params", PATH),
                    record("request . params", PATH),
                    record("ctx . params", PATH),
                    record("req . headers", HEADER),
                    record("request . headers", HEADER),
                    record("ctx . headers", HEADER),
                    record("req . cookies", COOKIE),
                    record("request . cookies", COOKIE),
                ]
            }
        }
        Syntax::Python => {
            const {
                &[
                    record("request . args", QUERY),
                    record("request . query_params", QUERY),
                    record("request . GET", QUERY),
                    record("request . view_args", PATH),
                    record("request . path_params", PATH),
                    record("request . headers", HEADER),
                    record("request . cookies", COOKIE),
                    record("request . COOKIES", COOKIE),
                ]
            }
        }
        Syntax::Rust => {
            const {
                &[
                    record("req . headers ( )", HEADER),
                    record("request . headers ( )", HEADER),
                    record("req . match_info ( )", PATH),
                ]
            }
        }
        Syntax::Kotlin => {
            const {
                &[
                    record("request . queryParameters", QUERY),
                    record("call . queryParameters", QUERY),
                    record("call . parameters", QUERY_OR_PATH),
                    record("request . headers", HEADER),
                    record("request . cookies", COOKIE),
                ]
            }
        }
        Syntax::Csharp => {
            const {
                &[
                    record("Request . Query", QUERY),
                    record("Request . RouteValues", PATH),
                    record("Request . Headers", HEADER),
                    record("Request . Cookies", COOKIE),
                ]
            }
        }
        Syntax::Php => {
            const {
                &[
                    record("$_GET", QUERY),
                    record("$_COOKIE", COOKIE),
                    record("request . query", QUERY),
                    record("request . headers", HEADER),
                    record("request . cookies", COOKIE),
                ]
            }
        }
        Syntax::Ruby => {
            const {
                &[
                    record("params", QUERY_OR_PATH),
                    record("request . headers", HEADER),
                    record("cookies", COOKIE),
                ]
            }
        }
        Syntax::Java | Syntax::Blood => &[],
    }
}

/// The methods that read one key of a record.
pub(super) const fn getters(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        Syntax::Go => &["Get"],
        Syntax::JavaScript | Syntax::Kotlin => &["get"],
        Syntax::Php => &["get", "getInt", "getString", "getBoolean"],
        Syntax::Python => &["get", "getlist"],
        Syntax::Rust => &["get", "query"],
        Syntax::Ruby => &["fetch", "require"],
        Syntax::Csharp => &["TryGetValue"],
        Syntax::Java | Syntax::Blood => &[],
    }
}

/// Calls that read a key in their first argument, or after `_ ,`.
pub(super) fn calls(syntax: Syntax) -> &'static [Record] {
    match syntax {
        Syntax::Go => {
            const {
                &[
                    record(". PathValue (", PATH),
                    record(". FormValue (", QUERY),
                    record("URLParam ( _ ,", PATH),
                    record(". URLParam (", PATH),
                    // Gin, Echo, Fiber.
                    record(". Query (", QUERY),
                    record(". DefaultQuery (", QUERY),
                    record(". GetQuery (", QUERY),
                    record(". QueryParam (", QUERY),
                    record(". Param (", PATH),
                    record(". Params (", PATH),
                    record(". GetHeader (", HEADER),
                    record(". Header . Get (", HEADER),
                    record("r . Cookie (", COOKIE),
                    record("req . Cookie (", COOKIE),
                    record("request . Cookie (", COOKIE),
                    record(". Request . Cookie (", COOKIE),
                    record(". Request ( ) . Cookie (", COOKIE),
                ]
            }
        }
        Syntax::JavaScript => {
            const {
                &[
                    record("req . get (", HEADER),
                    record("req . header (", HEADER),
                    record("request . header (", HEADER),
                    // Hono.
                    record("req . query (", QUERY),
                    record("req . param (", PATH),
                ]
            }
        }
        Syntax::Java | Syntax::Kotlin => {
            const {
                &[
                    record(". getParameter (", QUERY),
                    record(". getHeader (", HEADER),
                    record(". getQueryString (", QUERY),
                    record(". queryParam (", QUERY),
                    record(". pathVariable (", PATH),
                    record(". pathParam (", PATH),
                ]
            }
        }
        Syntax::Php => {
            const {
                &[
                    // Laravel.
                    record("request . get (", QUERY),
                    record("request ( ) . query (", QUERY),
                    record("request ( ) . input (", QUERY),
                    record("request ( ) . route (", PATH),
                    record("request ( ) . header (", HEADER),
                    record("request . query (", QUERY),
                    record("request . input (", QUERY),
                    record("request . route (", PATH),
                    record("request . header (", HEADER),
                    record("request . cookie (", COOKIE),
                ]
            }
        }
        Syntax::Blood => {
            const {
                &[
                    record("req . header (", HEADER),
                    record("request . header (", HEADER),
                ]
            }
        }
        _ => &[],
    }
}

/// A function of Blood's `pkg/http` that reads a key from the request.
pub(super) struct BloodReader {
    /// Its path after `http`, up to the arguments.
    pub(super) path: &'static str,
    /// How many arguments stand before the key.
    pub(super) before: usize,
    pub(super) locations: &'static [ParameterLocation],
}

pub(super) const fn reader(
    path: &'static str,
    before: usize,
    locations: &'static [ParameterLocation],
) -> BloodReader {
    BloodReader {
        path,
        before,
        locations,
    }
}

/// `query_param` of `std.url` and `http.Form` are left out: they also read a
/// form's body or the URL of another service.
pub(super) const BLOOD_READERS: &[BloodReader] = &[
    // app/app.blood: the methods, called as functions.
    reader(". Request . header (", 1, HEADER),
    reader(". At . header (", 1, HEADER),
    // app/middleware.blood and http.blood.
    reader(". request_header (", 2, HEADER),
    reader(". api_key_header (", 2, HEADER),
    reader(". header (", 2, HEADER),
    // app/routes.blood.
    reader(". header_str (", 2, HEADER),
    reader(". header_str_opt (", 2, HEADER),
    reader(". cookie_str (", 2, COOKIE),
    reader(". cookie_str_opt (", 2, COOKIE),
    reader(". query_str (", 1, QUERY),
    reader(". query_str_opt (", 1, QUERY),
    reader(". query_u64 (", 1, QUERY),
    reader(". path_str (", 1, PATH),
    reader(". path_u64 (", 1, PATH),
    // form.blood: from the value of the `Cookie` header.
    reader(". Cookie . get (", 1, COOKIE),
];

/// The attributes of an operation in app/api.blood that bind its parameters:
/// `@http.headers(tenant: "X-Tenant", accept)`.
pub(super) const BLOOD_BINDINGS: &[Record] = &[
    record("http . headers (", HEADER),
    record("http . cookies (", COOKIE),
    record("http . query_params (", QUERY),
];

/// The attributes of one parameter (app/route.blood) or field
/// (app/derive_query.blood), each with the label of the key.
pub(super) const BLOOD_ANNOTATIONS: &[(Record, &str)] = &[
    (record("http . Route (", QUERY), "query"),
    (record("http . Route (", HEADER), "header"),
    (record("http . Route (", COOKIE), "cookie"),
    (record("http . Query (", QUERY), "name"),
];

/// Stands for `http` where [`write_out_blood`] has put the key first. No source
/// has this word.
pub(super) const WRITTEN_OUT: &str = "@http";

/// Annotations that name the parameter declared after them, or, in Python, the
/// call whose `alias` does. The labels are those of the name.
pub(super) fn annotations(syntax: Syntax) -> (&'static [Record], &'static [&'static str]) {
    match syntax {
        Syntax::Java | Syntax::Kotlin => (
            const {
                &[
                    record("RequestParam", QUERY),
                    record("QueryParam", QUERY),
                    record("PathVariable", PATH),
                    record("PathParam", PATH),
                    record("RequestHeader", HEADER),
                    record("HeaderParam", HEADER),
                    record("CookieValue", COOKIE),
                    record("CookieParam", COOKIE),
                ]
            },
            &["value", "name"],
        ),
        Syntax::JavaScript => (
            const {
                &[
                    record("Query", QUERY),
                    record("Param", PATH),
                    record("Headers", HEADER),
                ]
            },
            &[],
        ),
        Syntax::Csharp => (
            const {
                &[
                    record("FromQuery", QUERY),
                    record("FromRoute", PATH),
                    record("FromHeader", HEADER),
                ]
            },
            &["Name"],
        ),
        Syntax::Php => (const { &[record("MapQueryParameter", QUERY)] }, &["name"]),
        Syntax::Python => (
            const {
                &[
                    record("Query", QUERY),
                    record("Path", PATH),
                    record("Header", HEADER),
                    record("Cookie", COOKIE),
                ]
            },
            &["alias"],
        ),
        Syntax::Rust | Syntax::Go | Syntax::Ruby | Syntax::Blood => (&[], &[]),
    }
}
