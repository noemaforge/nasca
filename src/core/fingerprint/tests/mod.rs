use super::*;

mod bridge;
mod deltas;
mod renames;

fn base_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Users API", "version": "1.0.0", "description": "Prose info" },
        "paths": {
            "/users/{id}": {
                "get": {
                    "summary": "Get a user",
                    "description": "Returns one user.",
                    "operationId": "getUser",
                    "tags": ["users"],
                    "externalDocs": { "url": "https://example.com/docs" },
                    "parameters": [
                        {
                            "name": "id",
                            "in": "path",
                            "required": true,
                            "description": "User identifier",
                            "schema": { "type": "string", "example": "abc" }
                        }
                    ],
                    "responses": {
                        "200": {
                            "description": "ok",
                            "headers": {
                                "X-Request-Id": {
                                    "description": "correlation",
                                    "schema": { "type": "string" }
                                }
                            },
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/User" }
                                }
                            }
                        }
                    },
                    "security": [{ "bearer": [] }]
                }
            }
        },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "description": "A user",
                    "required": ["id", "email"],
                    "properties": {
                        "id": { "type": "string", "format": "uuid", "description": "id prose" },
                        "email": { "type": "string", "examples": ["a@example.com"] },
                        "score": { "type": "number", "default": 0, "nullable": false, "minimum": 0 }
                    }
                }
            }
        }
    })
}
