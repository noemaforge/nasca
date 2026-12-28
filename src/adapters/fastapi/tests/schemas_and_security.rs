use super::super::*;
use super::*;

#[test]
fn pydantic_models_discovered_with_property_metadata() {
    let (_dir, repo) = write_repo(&[("app/models.py", MODELS)]);
    let discovery = discover(&repo, &[]);
    let names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Address", "Color", "User"]);

    let user = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "User")
        .expect("User schema");
    let name = &user.property_metadata["fullName"];
    assert_eq!(name.rust_name, "name");
    assert_eq!(name.wire_name, "fullName");
    assert_eq!(name.schema_type, SchemaType::String);
    assert!(name.required);
    assert_eq!(user.property_spans["fullName"].start_line, 19);

    let age = &user.property_metadata["age"];
    assert_eq!(age.schema_type, SchemaType::Integer);
    assert!(!age.required, "Optional fields are not required");
    assert_eq!(age.nullable, Some(true));

    let address = &user.property_metadata["address"];
    assert_eq!(address.schema_type, SchemaType::Object);
    assert_eq!(address.type_name.as_deref(), Some("Address"));
    assert_eq!(address.type_refs, ["Address"]);

    let colors = &user.property_metadata["colors"];
    assert_eq!(colors.schema_type, SchemaType::Array);
    assert_eq!(colors.item_type, Some(SchemaType::Object));
    assert!(colors.type_refs.contains(&"Color".to_owned()));

    // `Annotated[T, Field(...)]` metadata is merged like `= Field(...)`.
    let nickname = &user.property_metadata["nickName"];
    assert_eq!(nickname.rust_name, "nickname");
    assert_eq!(nickname.schema_type, SchemaType::String);
    assert!(
        nickname.required,
        "alias metadata alone keeps the field required"
    );
    let score = &user.property_metadata["score"];
    assert_eq!(score.schema_type, SchemaType::Integer);
    assert!(
        !score.required,
        "Field(default=...) makes the field optional"
    );

    // Common scalar types map to their JSON Schema primitive instead of
    // an opaque object.
    assert_eq!(
        user.property_metadata["email"].schema_type,
        SchemaType::String
    );
    assert_eq!(
        user.property_metadata["created"].schema_type,
        SchemaType::String
    );
    assert_eq!(
        user.property_metadata["price"].schema_type,
        SchemaType::Number
    );
    assert_eq!(
        user.property_metadata["uid"].schema_type,
        SchemaType::String
    );
    assert_eq!(
        user.property_metadata["link"].schema_type,
        SchemaType::String
    );

    let color = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Color")
        .expect("Color enum");
    assert!(color.property_metadata.is_empty() && color.property_spans.is_empty());
    let members: Vec<(&str, String)> = color
        .enum_values
        .iter()
        .map(|member| (member.name.as_str(), member.value.to_string()))
        .collect();
    assert_eq!(members[0], ("RED", "\"red\"".to_owned()));
    assert_eq!(members[1], ("GREEN", "\"green\"".to_owned()));
}

#[test]
fn pydantic_inheritance_merges_base_fields() {
    let source = r#"from typing import Optional

from pydantic import BaseModel


class UserBase(BaseModel):
    email: str
    full_name: Optional[str] = None


class UserCreate(UserBase):
    password: str


class UserPublic(UserBase):
    id: int
"#;
    let (_dir, repo) = write_repo(&[("app/schemas.py", source)]);
    let discovery = discover(&repo, &[]);
    let names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["UserBase", "UserCreate", "UserPublic"]);
    let create = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "UserCreate")
        .expect("UserCreate");
    assert!(create.property_metadata.contains_key("email"));
    assert!(create.property_metadata.contains_key("full_name"));
    assert!(create.property_metadata.contains_key("password"));
    assert!(!create.property_metadata["full_name"].required);
}

#[test]
fn handler_seeds_cover_body_response_and_return_models() {
    let models = r#"from pydantic import BaseModel


class ItemIn(BaseModel):
    name: str


class ItemOut(BaseModel):
    id: int
    name: str
"#;
    let routes = r#"from fastapi import APIRouter, Body, Depends, FastAPI

from app.models import ItemIn, ItemOut

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.post("/items", response_model=ItemOut)
async def create_item(item: ItemIn = Body(...)) -> ItemOut:
    return ItemOut(id=1, name=item.name)


@router.get("/items", response_model=list[ItemOut])
async def list_items() -> list[ItemOut]:
    return []
"#;
    let (_dir, repo) = write_repo(&[("app/models.py", models), ("app/routes.py", routes)]);
    let discovery = discover(&repo, &[]);
    let create = find_route(&discovery, Method::Post, "/items");
    assert!(create.schema_seeds.contains(&"ItemIn".to_owned()));
    assert!(create.schema_seeds.contains(&"ItemOut".to_owned()));
    assert!(!create.schema_seed_unknown);
    assert!(create.nearby_schema_spans.contains_key("ItemIn"));
    assert!(create.nearby_schema_spans.contains_key("ItemOut"));
    assert_citation_matches(&repo, &create.nearby_schema_spans["ItemIn"]);
    let list = find_route(&discovery, Method::Get, "/items");
    assert!(list.schema_seeds.contains(&"ItemOut".to_owned()));
}

#[test]
fn responses_mapping_models_are_seeded() {
    let models = r#"from pydantic import BaseModel


class Message(BaseModel):
    message: str


class ItemOut(BaseModel):
    id: int
"#;
    let routes = r#"from fastapi import APIRouter, FastAPI

from app.models import ItemOut, Message

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get(
    "/items",
    response_model=list[ItemOut],
    responses={
        404: {"model": Message},
        409: {"model": Message, "description": "conflict"},
        410: {"model": str},
    },
)
async def list_items() -> list[ItemOut]:
    return []
"#;
    let (_dir, repo) = write_repo(&[("app/models.py", models), ("app/routes.py", routes)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Get, "/items");
    assert!(route.schema_seeds.contains(&"Message".to_owned()));
    assert!(route.schema_seeds.contains(&"ItemOut".to_owned()));
    assert!(route.nearby_schema_spans.contains_key("Message"));
}

#[test]
fn unannotated_handler_marks_seed_unknown() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/ping")
def ping():
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Get, "/ping");
    assert!(route.schema_seeds.is_empty());
    assert!(route.schema_seed_unknown);
}

#[test]
fn auth_dependency_sets_security_hint() {
    let source = r#"from fastapi import APIRouter, Depends, FastAPI
from fastapi.security import HTTPBearer

app = FastAPI()
router = APIRouter()
app.include_router(router)
bearer = HTTPBearer()


@router.get("/public")
async def public() -> dict:
    return {}


@router.get("/private", dependencies=[Depends(bearer)])
async def private() -> dict:
    return {}


@router.get("/me")
async def me(user: dict = Depends(get_current_user)) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        find_route(&discovery, Method::Get, "/public").security,
        Some(SecurityHint {
            requires_auth: false
        })
    );
    assert_eq!(
        find_route(&discovery, Method::Get, "/private").security,
        Some(SecurityHint {
            requires_auth: true
        })
    );
    assert_eq!(
        find_route(&discovery, Method::Get, "/me").security,
        Some(SecurityHint {
            requires_auth: true
        })
    );
}

#[test]
fn ancestor_router_and_app_dependencies_set_security_hint() {
    let source = r#"from fastapi import APIRouter, Depends, FastAPI

app = FastAPI(dependencies=[Depends(verify_token)])
parent = APIRouter(dependencies=[Depends(get_current_user)])
child = APIRouter(prefix="/child")
public_child = APIRouter(prefix="/public")

parent.include_router(child)
app.include_router(parent, prefix="/api")
app.include_router(public_child)


@child.get("/items")
async def items() -> dict:
    return {}


@public_child.get("/open")
async def open_route() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        find_route(&discovery, Method::Get, "/api/child/items").security,
        Some(SecurityHint {
            requires_auth: true
        })
    );
    assert_eq!(
        find_route(&discovery, Method::Get, "/public/open").security,
        Some(SecurityHint {
            requires_auth: true
        }),
        "the app-level dependency applies to every mounted router"
    );
}

#[test]
fn auth_name_heuristic_distinguishes_guards_from_data_dependencies() {
    let source = r#"from fastapi import APIRouter, Depends, FastAPI, Security
from fastapi.security import HTTPBearer

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get("/parent", dependencies=[Depends(require_parent)])
async def parent() -> dict:
    return {}


@router.get("/db")
async def db(session=Depends(get_db)) -> dict:
    return {}


@router.get("/security")
async def security(creds=Security(HTTPBearer())) -> dict:
    return {}


@router.get("/settings")
async def settings(settings=Depends(get_settings)) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let requires_auth = |path: &str| {
        find_route(&discovery, Method::Get, path)
            .security
            .expect("security hint")
            .requires_auth
    };
    assert!(
        requires_auth("/parent"),
        "Depends(require_parent) is a guard"
    );
    assert!(
        !requires_auth("/db"),
        "Depends(get_db) is a data dependency"
    );
    assert!(requires_auth("/security"), "Security(...) is a scheme");
    assert!(
        !requires_auth("/settings"),
        "Depends(get_settings) is a data dependency"
    );
}
