FROM rust:1.96
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
  libwebkit2gtk-4.1-dev pkg-config libssl-dev libayatana-appindicator3-dev \
  librsvg2-dev libdbus-1-dev libxdo-dev >/dev/null 2>&1 \
  && rustup component add clippy rustfmt >/dev/null 2>&1
