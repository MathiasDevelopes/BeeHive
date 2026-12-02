# docker buildx bake            -> cordial, worker, control
# docker buildx bake worker     -> cordial is built first: the worker's `FROM cordial`
#                                  resolves to the cordial target below
variable "REGISTRY" { default = "beehive" }
variable "TAG"      { default = "dev" }
# Only for builds behind a TLS-intercepting proxy (see `just build`).
variable "BUILD_CA"      { default = "" }
variable "BUILD_NETWORK" { default = "default" }

group "default" { targets = ["worker", "control"] }

target "_common" {
  context = "."
  network = BUILD_NETWORK
  secret  = BUILD_CA != "" ? ["id=build_ca,src=${BUILD_CA}"] : []
  labels  = {
    "org.opencontainers.image.source" = "beehive"
  }
}

target "cordial" {
  inherits   = ["_common"]
  dockerfile = "docker/Dockerfile.cordial"
  target     = "cordial"
  tags       = ["${REGISTRY}/cordial:${TAG}"]
}

target "worker" {
  inherits   = ["_common"]
  dockerfile = "docker/Dockerfile.fuzzy"
  target     = "worker"
  contexts   = { cordial = "target:cordial" }
  tags       = ["${REGISTRY}/worker:${TAG}"]
}

target "control" {
  inherits   = ["_common"]
  dockerfile = "docker/Dockerfile.control"
  target     = "control"
  tags       = ["${REGISTRY}/control:${TAG}"]
}
