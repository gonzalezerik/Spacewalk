FROM docker.io/library/rust:1.94.0
RUN apt-get -o APT::Sandbox::User=root update && apt-get -o APT::Sandbox::User=root install -y --no-install-recommends pkg-config libopus-dev clang cmake libssl-dev espeak-ng && rm -rf /var/lib/apt/lists/*
RUN rustup component add rustfmt clippy
WORKDIR /work
