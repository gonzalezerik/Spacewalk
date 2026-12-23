# Pinned Nix dev image for `scripts/podman-dev.sh`.
# Digest is the `latest` manifest pulled 2026-12-21 (Nix 2.36.1);
# bump deliberately, never to a floating tag.
FROM docker.io/nixos/nix@sha256:c6d705b3a31501522d4492c4c136d785618a593ea0f30a6be1cbf3e5d8e0fc90

ENV NIXPKGS_ALLOW_UNFREE=1
WORKDIR /workspace
