from uuid import UUID

from fastapi import Depends, FastAPI, Response, status
from fastapi.security import HTTPBearer
from pydantic import BaseModel


class Node(BaseModel):
    id: UUID
    label: str
    children: list["Node"]


class NodeList(BaseModel):
    items: list[Node]


class Error(BaseModel):
    detail: str


app = FastAPI(title="Port conformance", version="1.0.0")
bearer = HTTPBearer()


@app.get("/nodes", response_model=NodeList)
async def list_nodes() -> NodeList:
    return NodeList(items=[])


@app.post("/nodes", response_model=Node, status_code=status.HTTP_201_CREATED)
async def create_node(node: Node, response: Response) -> Node:
    headers = {"X-Request-Id": str(node.id)}
    response.headers.update(headers)
    return node


@app.get("/nodes/{id}", response_model=Node, responses={401: {"model": Error}, 404: {"model": Error}})
async def get_node(id: UUID, _credentials=Depends(bearer)) -> Node:
    return Node(id=id, label="root", children=[])
