# syntax=docker/dockerfile:1
# The admin, agent, browser, controller and proxy images, and the benchmark baseline: one target each, built from the
# repository root, e.g. docker build --target browser -t easi-run/browser:dev .
# They share two stages: `build`, one cargo invocation for every Rust program they ship, so one build compiles each
# shared crate once and each image copies its own programs from /out; and `chrome`, so the browser and the baseline
# install one Google Chrome. (The display and the fixture host have Dockerfiles of their own.) The admin, agent,
# controller and proxy images are distroless: glibc and libgcc, no shell, no package manager.
#
# The browser image is two targets: `browser-base`, everything but Chrome, which CI publishes; and `browser`, which adds
# Google Chrome to it, since Google's terms let no one else ship Chrome. BROWSER_BASE names the image it adds Chrome
# to: the `browser-base` stage by default, or, from install.sh, the published image by digest (`--build-arg
# BROWSER_BASE=ghcr.io/julianosig/easi.run-browser@sha256:...`), and then nothing else here is built.
ARG BROWSER_BASE=browser-base
# The agent's driver is compiled in the `driver` target, and published alone as an image when its recipe changes
# (scripts/driver.sh), so that no other build compiles it again. CUA_DRIVER names what the agent image takes it from:
# that image by digest, or the `driver` stage, which builds it here (`--build-arg CUA_DRIVER=driver`). Its recipe is
# the version and commit below and the patches in scripts/patches; the agent image refuses a driver built from another.
ARG CUA_DRIVER=ghcr.io/julianosig/easi.run-driver:0.77.0-ea6ca39d49e3-a350d87fa755@sha256:17d3958a25ddb3e2de8ca49196091138e76d7cd5d7b71a7e409cd70779ac8646
ARG CUA_DRIVER_VERSION=0.77.0
ARG CUA_DRIVER_COMMIT=ea6ca39d49e3337f21ac71e08587926f2393f55d

# The workspace as cargo reads it: its manifest and lock file, every member's manifest, sources and build script (cargo
# loads each member, built or not), the patched dependencies, and the Wayland protocol the crates generate code from;
# so a change to the client, a test, or a fixture leaves the stages below cached. display/Dockerfile and
# bench/Dockerfile copy the same.
FROM docker.io/library/rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS workspace
WORKDIR /src
COPY --parents Cargo.toml Cargo.lock admin/Cargo.toml admin/src affinity/Cargo.toml affinity/src agent/Cargo.toml \
    agent/src bench/Cargo.toml bench/src browser/launch/Cargo.toml browser/launch/build.rs browser/launch/src \
    controller/Cargo.toml controller/src display/Cargo.toml display/build.rs display/src egress/Cargo.toml egress/src \
    line/Cargo.toml line/src locale/Cargo.toml locale/src protocol/Cargo.toml protocol/src protocol/wayland \
    proxy/Cargo.toml proxy/src tests/Cargo.toml tests/src third_party/wayland-backend \
    third_party/wtransport ./

# Its dependency skeleton (scripts/skeleton.sh), which only a manifest or the lock file changes.
FROM workspace AS skeleton
COPY scripts/skeleton.sh /skeleton.sh
RUN /skeleton.sh /src

# The runtime programs' dependencies, compiled from the skeleton into this stage's own layer (no cache mount): a CI
# runner keeps image layers between runs but no cargo target directory, so a source change then compiles the
# workspace's crates alone. The skeleton's own crates are cleaned away, so none of them stands in for the real one.
FROM docker.io/library/rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS deps
WORKDIR /src
COPY --from=skeleton /src ./
RUN --mount=type=cache,id=cargo-registry-main,target=/usr/local/cargo/registry,sharing=locked \
    cargo build --locked --release -p admin -p agent -p browser-launch -p controller -p proxy \
    && cargo clean --release $(cat .members) && mv target /deps

# The runtime images' Rust programs. The target directory is a cache mount, so a local rebuild compiles only what
# changed; an empty one (a CI runner's) starts from the dependencies above.
FROM deps AS build
COPY --from=workspace /src ./
RUN --mount=type=cache,id=cargo-registry-main,target=/usr/local/cargo/registry,sharing=locked --mount=type=cache,id=cargo-target-main,target=/src/target \
    { [ -e target/release ] || cp -a /deps/. target/; } \
    && cargo build --locked --release -p admin -p agent -p browser-launch -p controller -p proxy \
    && install -D -m 0555 -t /out target/release/admin target/release/agent-mcp target/release/agent-idle \
        target/release/browser-launch target/release/dpkg-prune target/release/controller target/release/proxy \
    && install -d -m 0700 /out/admin-state
# What each image owes for what it ships, in its /usr/share/doc/easi.run (scripts/notices.py): the repository's
# LICENSE, SOURCE (where its source is: the commit CI builds it from, SOURCE_REVISION), and the license and notice texts
# of the crates its programs link (with the features this stage's one build unifies), from the sources cargo fetched; a
# crate with none fails the build. Every crate of the lock file is fetched, as cargo metadata reads them all.
COPY scripts/notices.py scripts/notices.py
COPY scripts/notices scripts/notices
COPY LICENSE LICENSE
ARG SOURCE_REVISION=
RUN --mount=type=cache,id=cargo-registry-main,target=/usr/local/cargo/registry,sharing=locked \
    cargo fetch --locked --target x86_64-unknown-linux-gnu \
    && for image in admin:admin controller:controller proxy:proxy agent:agent browser:browser-launch; do \
        python3 scripts/notices.py source "/out/notices/${image%%:*}" "$SOURCE_REVISION" \
        && python3 scripts/notices.py cargo "/out/notices/${image%%:*}/rust-crates.md" "${image#*:}" \
            --built-with admin,agent,browser-launch,controller,proxy || exit 1; \
    done

# Debian, which every stage that installs its packages starts from (and install.sh's ROOT_IMAGE).
FROM docker.io/library/debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS debian-base

# Google Chrome's current stable package, from Google's signed apt repository. Its key is trusted only as the one
# certificate with the fingerprint EB4C1BFD4F042F6DDDCCEC917721F63BD38B4796 (Google's Linux package signing key), and
# apt checks the repository's signed index against it, then the package's SHA-256 against the index. The index is
# fetched on every build, so a new Chrome stable runs this stage again, while an unchanged package keeps the stages
# that copy it cached.
FROM debian-base AS chrome
ADD https://dl.google.com/linux/linux_signing_key.pub /tmp/google.pub
ADD https://dl.google.com/linux/chrome/deb/dists/stable/InRelease /tmp/InRelease
RUN set -eu; apt-get update; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates gpg; \
    export GNUPGHOME=/tmp/gnupg; mkdir -m 0700 "$GNUPGHOME"; \
    keys="$(gpg --batch --show-keys --with-colons /tmp/google.pub | awk -F: '$1 == "pub" {p = 1} $1 == "fpr" && p {print $10; p = 0}')"; \
    [ "$keys" = EB4C1BFD4F042F6DDDCCEC917721F63BD38B4796 ]; \
    gpg --batch --dearmor </tmp/google.pub >/usr/share/keyrings/google-chrome.gpg; \
    echo "deb [arch=amd64 signed-by=/usr/share/keyrings/google-chrome.gpg] https://dl.google.com/linux/chrome/deb/ stable main" \
        >/etc/apt/sources.list.d/google-chrome.list; \
    apt-get update; mkdir /chrome; chown _apt /chrome; cd /chrome; apt-get download google-chrome-stable; \
    mv google-chrome-stable_*_amd64.deb google-chrome-stable.deb

# The admin web application and its client.
FROM docker.io/library/node:26@sha256:dbb2466ce9312874d6fb2e7424c0b85a11ba3da17d1c322d0760c78c47d031ff AS client
WORKDIR /src/client
COPY client/package.json client/package-lock.json ./
RUN npm ci --no-audit --no-fund
# The languages and message formatting the client shares with the site (i18n/), beside it as in the repository.
COPY i18n/ /src/i18n/
COPY client/ ./
# The bench profile sets CLIENT_BENCH=1 to add the benchmark page; the runtime image has none.
ARG CLIENT_BENCH=0
# The SDK the build put in dist/sdk/ moves out of the page's files: it is served once, at /sdk/ (not also under the
# page's own path, such as /demo/sdk/). The client's tests run in scripts/check.sh and CI, which gate every change, and
# not in each installation's build.
RUN if [ "$CLIENT_BENCH" = 1 ]; then npm run build:bench; else npm run build; fi && mv dist/sdk /src/sdk
# The license and notice texts of the npm packages the page bundles (its fonts' included), for the admin image.
COPY scripts/notices.py /src/scripts/notices.py
COPY scripts/notices /src/scripts/notices
RUN python3 /src/scripts/notices.py npm /src/notices/npm-packages.md /src/client

# The base of every Rust server's image: the C runtime its binaries link, no shell, no package manager.
FROM gcr.io/distroless/cc-debian13@sha256:d3060f1f46d2e4b2e11b5dfc1244df4402ec9f3e3cc2ecca5eae6bd1ee76890a AS runtime

FROM runtime AS admin
COPY --from=build /out/admin /usr/local/bin/admin
COPY --from=client /src/client/dist /srv/admin
# The viewer SDK, served at /sdk/ even when ADMIN_STATIC points at a custom client.
COPY --from=client /src/sdk /srv/sdk
COPY --from=build /out/notices/admin/ /usr/share/doc/easi.run/
COPY --from=client /src/notices/ /usr/share/doc/easi.run/
# An empty named volume mounted here takes this owner and mode on first use.
COPY --from=build --chown=10004:10014 /out/admin-state /var/lib/admin
USER 10004:10014
ENTRYPOINT ["/usr/local/bin/admin"]

# The Cua Driver, built from its source as its release builds it (its locked dependencies, its own toolchain, the same
# packages and features), with the changes in scripts/patches (each `cua-driver-*.patch`, applied in name order; the
# recipe holds a digest of their names and digests):
# - cua-driver-occlusion.patch: a page read finds what covers each element among the few layout boxes that can cover
#   anything, taken once, instead of walking the DOM for every box on the page, so a dense page's first read is about
#   fifteen times faster than with the release (the whole page six to ten times), element for element the same
#   (docs/benchmark.md, Agent page reads);
# - cua-driver-active-tab.patch: binding a window names its selected tab from the browser's own tab strip when the
#   tabs' titles cannot (tabs sharing a title, as restored ones never loaded do, or a window title not yet caught up
#   with a navigation), where the release then names no tab active;
# - cua-driver-editable-value.patch: a window read gives a labelled text field of a page (an input, a text area, the
#   address bar) what it holds as its value, which Chrome says through the field's text and editable state rather than
#   the editable-text interface the release looks for (trycua/cua#8517, kept to text fields, and a text area's lines
#   kept on its row), and a closed list of options the one chosen; a password field's text is never shown;
# - cua-driver-pacing.patch: the page tools' trusted input comes at a person's pace, as a page measures it: the pointer
#   travels to where it clicks, hovers, scrolls or drags along an eased, slightly curved path, a button stays down for
#   a moment, a wheel turns in notches, and a text of up to 120 characters is typed key by key (its physical key and
#   code, Shift around a capital, a typist's uneven pauses) in either `browser_type` mode, `insert_text` inserting a
#   text with a line break whole and at once what twelve seconds did not type, where the release presses and releases
#   in the same millisecond where the pointer never was and inserts a text at once;
# - cua-driver-pointer-click.patch: a click by element asks the display to make it with the pointer, which it does when
#   the page shown says the element is on top (the display's `l` line), where the release makes the element's accessible
#   action, a click no pointer made; and an injection line is waited for 20 seconds, as the display plays it at a
#   person's pace, where the release waits 5;
# - cua-driver-window-keyboard.patch: while the browser has several windows, a keyboard call goes to the one shown when it
#   names it (by its number or an element of it), which the driver checks with the display (its `v` line) and with the
#   browser's accessibility, where the release names the process alone, which the display refuses; a window's number stays
#   its own once another closed; and the display's navigation keys are no longer refused by the driver.
# The source is the release's tag by its commit, which names every byte fetched, and of it only the driver's
# workspace and what its build reads beside it.
FROM docker.io/library/rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS driver-build
ARG CUA_DRIVER_VERSION
ARG CUA_DRIVER_COMMIT
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends pkg-config libx11-dev libxi-dev \
        libxext-dev libxkbcommon-dev libxcb1-dev libxtst-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /cua-src
RUN git init -q . && git remote add origin https://github.com/trycua/cua.git \
    && git sparse-checkout set --cone libs/cua-driver/rust libs/cua libs/images \
    && git fetch -q --depth 1 --filter=blob:none origin "$CUA_DRIVER_COMMIT" && git checkout -q FETCH_HEAD \
    && [ "$(git rev-parse HEAD)" = "$CUA_DRIVER_COMMIT" ] \
    && grep -qx "version = \"$CUA_DRIVER_VERSION\"" libs/cua-driver/rust/Cargo.toml
COPY scripts/patches/ /tmp/patches/
RUN for patch in /tmp/patches/cua-driver-*.patch; do git apply "$patch" || exit 1; done && cd libs/cua-driver/rust \
    && cargo build --locked --release -p cua-driver -p cursor-theme-cli -p cua-driver-sdk \
        --features cua-driver/portal-input \
    && mkdir /cua && cp target/release/cua-driver /cua/cua-driver && rm -rf target \
    && manifest=$(cd /tmp/patches && LC_ALL=C sha256sum cua-driver-*.patch) \
    && digest=$(printf '%s\n' "$manifest" | sha256sum) \
    && printf 'version %s\ncommit %s\npatches %s\n' "$CUA_DRIVER_VERSION" "$CUA_DRIVER_COMMIT" "${digest%% *}" \
        > /cua/recipe

# The driver alone, as scripts/driver.sh publishes it: the binary, the recipe it was built from, the changes made to
# its source, and its license and notices.
FROM scratch AS driver
COPY --from=driver-build /cua/ /cua/
COPY scripts/patches/ /cua/patches/
COPY scripts/notices/cua-driver-rs-0.77.0/ /usr/share/doc/easi.run/cua-driver/

# The driver the agent image takes (CUA_DRIVER, above), only if it was built from this file's recipe: a version, a
# commit or a patch changed here without the image published of them fails the build, and names the way out.
FROM ${CUA_DRIVER} AS driver-pinned
FROM debian-base AS cua
ARG CUA_DRIVER_VERSION
ARG CUA_DRIVER_COMMIT
COPY --from=driver-pinned /cua/cua-driver /cua/recipe /cua/
COPY scripts/patches/ /tmp/patches/
RUN manifest=$(cd /tmp/patches && LC_ALL=C sha256sum cua-driver-*.patch) \
    && digest=$(printf '%s\n' "$manifest" | sha256sum) \
    && printf 'version %s\ncommit %s\npatches %s\n' "$CUA_DRIVER_VERSION" "$CUA_DRIVER_COMMIT" "${digest%% *}" \
        | cmp -s - /cua/recipe \
    || { echo "CUA_DRIVER names a driver built from another recipe than this Dockerfile's: build it here" \
        "(--build-arg CUA_DRIVER=driver), or publish this one (scripts/driver.sh --push)" >&2; exit 1; }

# The driver's X11 and keymap libraries (all MIT/X11 or BSD), with their dpkg records and copyright files.
FROM debian-base AS agent-files
ARG PACKAGES="libx11-6 libxi6 libxext6 libxtst6 libxcb1 libxau6 libxdmcp6 libxkbcommon0 xkb-data libx11-data"
# Every file and symbolic link each package installs, without manual pages and lintian overrides; any failed step
# fails the build, so the image never lacks a library the driver loads only at run time.
RUN set -eu; apt-get update; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $PACKAGES; \
    mkdir -p /out/var/lib/dpkg/status.d; \
    for p in $PACKAGES; do \
      dpkg -L $p > /tmp/files; \
      while read -r f; do \
        if [ -L "$f" ] || { [ -f "$f" ] && ! echo "$f" | grep -q '^/usr/share/\(man\|lintian\)'; }; then \
          mkdir -p "/out$(dirname "$f")" && cp -a "$f" "/out$f" || exit 1; \
        fi; \
      done < /tmp/files; \
      dpkg-query -s $p > /out/var/lib/dpkg/status.d/$p; \
    done

# The automation agent: the driver above, started only by the controller's exec of agent-mcp.
FROM runtime AS agent
COPY --from=agent-files /out/ /
COPY --from=cua --chmod=0111 /cua/cua-driver /usr/local/bin/cua-driver
# Both of the agent's own programs are execute-only too, so the kernel marks them non-dumpable from their exec: in
# DevTools mode Chrome shares their uid and PID namespace, and could otherwise reach the agent's mount namespace through
# /proc/<pid>/root, a handle that a later exec of the driver would not revoke.
COPY --from=build --chmod=0111 /out/agent-mcp /usr/local/bin/agent-mcp
COPY --from=build --chmod=0111 /out/agent-idle /usr/local/bin/agent-idle
# The Cua Driver's own license and third-party notices, and those of the crates it links (scripts/notices/README.md).
COPY --from=build /out/notices/agent/ /usr/share/doc/easi.run/
COPY scripts/notices/cua-driver-rs-0.77.0/ /usr/share/doc/easi.run/cua-driver/
USER 10005:10005
ENTRYPOINT ["/usr/local/bin/agent-idle"]

# What Google Chrome (stable, the owner-approved proprietary exception in docs/licenses.md) runs with, without Chrome:
# the easi.run compositor's client side, the session and accessibility buses, the PulseAudio daemon that carries its
# sound to the display, and every package Chrome's package depends on, which apt-get satisfy installs from its
# Pre-Depends and Depends fields, so no file of Chrome's, nor anything its install scripts write (its icons, its
# repository's key), is here. The fields are kept, for the `chrome-files` stage to compare with the package it adds.
# Debian's image can trail its security updates by weeks, so the packages it ships are upgraded first: what it holds is
# then as current as what apt adds.
FROM debian-base AS browser-rootfs
COPY --from=chrome /chrome/google-chrome-stable.deb /tmp/google-chrome-stable.deb
RUN apt-get update --error-on=any && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y --no-install-recommends \
    && deb=/tmp/google-chrome-stable.deb \
    && DEBIAN_FRONTEND=noninteractive apt-get satisfy -y --no-install-recommends "$(dpkg-deb -f "$deb" Pre-Depends)" \
        "$(dpkg-deb -f "$deb" Depends)" "dbus-daemon, at-spi2-core, pulseaudio, libegl1, libgles2, fonts-dejavu-core, \
        fonts-liberation2, fonts-noto-core, fonts-noto-color-emoji, fonts-noto-cjk" \
    && mkdir -p /etc/display-browser && dpkg-deb -f "$deb" Pre-Depends Depends >/etc/display-browser/chrome-depends \
    && rm -rf /var/lib/apt/lists/* /tmp/google-chrome-stable.deb \
    && groupadd -g 10001 browser && groupadd -g 10011 wayland && groupadd -g 10012 bus \
    && groupadd -g 10005 agent && groupadd -g 10016 proxyclients \
    && useradd -u 10001 -g 10001 -G 10011,10012,10016 -M -d /home/browser -s /usr/sbin/nologin browser \
    && useradd -u 10005 -g 10005 -G 10012 -M -d /tmp -s /usr/sbin/nologin agent \
    && sed -i 's#<allow user="root"/>#<allow user="browser"/><allow user="agent"/>#' \
        /usr/share/defaults/at-spi2/accessibility.conf \
    && mkdir -p /home/browser /downloads /run/browser/bus /run/browser/wayland /run/browser/proxy \
        /etc/opt/chrome/policies/managed \
    && chown 10001:10001 /home/browser /downloads
COPY browser/policy.json /etc/opt/chrome/policies/managed/display.json
COPY browser/session.conf /etc/display-browser/session.conf
COPY browser/pulse-client.conf /etc/display-browser/pulse-client.conf
# PulseAudio keeps only the modules browser-launch loads: the native protocol on a private socket, the pipe sink that
# writes to the display's FIFO, and suspend on idle. Its tools and the dependencies only other modules use (the ALSA
# plugins and their codecs, JACK, GStreamer, FFTW, echo cancellation) are pruned below.
RUN cd /usr/lib/pulse-17.0+dfsg1/modules \
    && find . -type f ! -name module-native-protocol-unix.so ! -name libprotocol-native.so \
        ! -name module-pipe-sink.so ! -name module-suspend-on-idle.so -delete \
    && rm -rf /etc/pulse /usr/share/pulseaudio
COPY --from=build /out/browser-launch /usr/local/bin/browser-launch
COPY --from=build /out/notices/browser/ /usr/share/doc/easi.run/
# Nothing at run time executes a shell, core utilities, a package manager, or login tooling: remove those programs
# (GPL-licensed) and the libraries and data only removed packages use, without a shell, and keep the libraries
# Chromium, D-Bus, and AT-SPI link.
COPY --from=build /out/dpkg-prune /dpkg-prune
RUN ["/dpkg-prune", "apt", "libapt-pkg7.0", "bash", "coreutils", "diffutils", "findutils", "grep", "gzip", \
     "hostname", "login", "login.defs", "passwd", "mount", "util-linux", "sysvinit-utils", "init-system-helpers", \
     "bsdutils", "debianutils", "perl-base", "sed", "tar", "libsemanage2", "libsemanage-common", "libpam-modules", \
     "libpam-modules-bin", "libpam-runtime", "libdebconfclient0", "base-passwd", "dconf-service", \
     "gtk-update-icon-cache", "libdb5.3t64", "ncurses-bin", "systemd", "systemd-sysv", "libsystemd-shared", \
     "libpam-systemd", "dbus-user-session", "procps", "libproc2-0", "libsensors-config", "openssl", \
     "libtiff6", "libjbig0", \
     "pulseaudio-utils", "libpulsedsp", "libcap2-bin", "adduser", \
     "libfftw3-single3", "libgstreamer1.0-0", "libgstreamer-plugins-base1.0-0", "libwebrtc-audio-processing-1-3", \
     "libabsl20240722", "libasound2-plugins", "libjack-jackd2-0", "libsamplerate0", "libspeex1", \
     "libavcodec61", "libavutil59", "libswresample5", "libaom3", "libcodec2-1.2", "libgsm1", "libhwy1t64", \
     "libjxl0.11", "libnuma1", "librav1e0.7", "librsvg2-2", "libshine3", "libsnappy1v5", "libsvtav1enc2", \
     "libtheoradec1", "libtheoraenc1", "libtwolame0", "libva-drm2", "libva-x11-2", "libva2", "libvdpau1", \
     "libvpl2", "libvpx9", "libwebpmux3", "libx264-164", "libx265-215", "libxvidcore4", "libzvbi-common", \
     "libzvbi0t64", "ocl-icd-libopencl1", "iso-codes", \
     "mawk", "dash", "dpkg", \
     "wget", "xdg-utils", "libcurl3t64-gnutls", "libldap2", "libsasl2-2", "libsasl2-modules-db", "libnghttp2-14", \
     "libnghttp3-9", "libngtcp2-16", "libngtcp2-crypto-gnutls8", \
     "libacl1", "libattr1", "libcrypt1", "libpam0g", "liblastlog2-2", "libsmartcols1", "libuuid1", "libncursesw6", \
     "libseccomp2", "libsepol2", "libice6", "libsm6", "libpsl5t64", "librtmp1", "libssh2-1t64", "libdav1d7", \
     "libopenjp2-7", "libdeflate0", "liblerc4", "libwebp7", "libsharpyuv0", "libdconf1", "debconf", \
     "debian-archive-keyring", "sqv", "dbus", "dbus-system-bus-common"]

# One flat layer: the removed programs exist in no layer at all.
FROM scratch AS browser-base
COPY --from=browser-rootfs / /
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/browser-launch"]

FROM ${BROWSER_BASE} AS browser-parent

# Chrome's files, as dpkg would install them here (without the manual page and changelog this image's dpkg leaves out,
# and the cron job that would add Google's repository), and the base's package database with Chrome's entry added, so
# the image's SBOM lists it. A Chrome whose package declares other dependencies than the ones the base was built for
# (exactly) stops here: the next release's base follows them.
FROM chrome AS chrome-files
COPY --from=browser-parent /etc/display-browser/chrome-depends /var/lib/dpkg/status /base/
RUN set -eu; deb=/chrome/google-chrome-stable.deb; \
    if [ "$(dpkg-deb -f "$deb" Pre-Depends Depends)" != "$(cat /base/chrome-depends)" ]; then \
      echo "Google's newest Chrome stable, $(dpkg-deb -f "$deb" Version), declares other dependencies than this release's browser image was built for: the next release's image follows them" >&2; \
      exit 1; \
    fi; \
    dpkg-deb -x "$deb" /out; \
    rm -rf /out/etc/cron.daily /out/usr/share/man /out/usr/share/doc/google-chrome-stable/changelog.gz; \
    mkdir -p /out/var/lib/dpkg; \
    { printf '%s\n\n' "$(cat /base/status)"; dpkg-deb -f "$deb" | sed '/^Package:/a Status: install ok installed'; echo; } \
        >/out/var/lib/dpkg/status

# The browser: the base with Chrome. Chrome printing its version proves it finds every library it links (the RUN, in
# exec form, needs no shell, and leaves no file).
FROM browser-parent AS browser
COPY --from=chrome-files /out/ /
RUN ["/opt/google/chrome/chrome", "--version"]

FROM runtime AS controller
COPY --from=build /out/controller /controller
COPY browser/seccomp.json /etc/controller/browser-seccomp.json
COPY --from=build /out/notices/controller/ /usr/share/doc/easi.run/
# The Docker socket's group and the controller volume's group (10015) come from the service's group_add.
USER 10006:10006
ENTRYPOINT ["/controller"]

FROM runtime AS proxy
COPY --from=build /out/proxy /proxy
COPY --from=build /out/notices/proxy/ /usr/share/doc/easi.run/
USER 10003:10003
ENTRYPOINT ["/proxy"]

# The benchmark baseline (bench profile only, never a runtime image): the same Google Chrome as easi.run's browser
# (the same package, from the same stage, and its fonts and Mesa for WebGL) on KasmVNC 1.5.0's X server, with
# KasmVNC's own web client (its noVNC fork) at /vnc.html, over HTTPS with the image's snakeoil certificate (its user is
# in ssl-cert, as KasmVNC's setup asks). KasmVNC is GPL-2.0 and Google Chrome proprietary; this image is built locally
# for measurement and not distributed (see the README's license section).
FROM debian-base AS baseline
ADD --checksum=sha256:80b241de7dfe53bba2b7e1cc5ac8c5246d72271efa16be2d4f76607f30fab1c4 \
    https://github.com/kasmtech/KasmVNC/releases/download/v1.5.0/kasmvncserver_trixie_1.5.0_amd64.deb /tmp/kasmvnc.deb
COPY --from=chrome /chrome/google-chrome-stable.deb /tmp/google-chrome-stable.deb
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        /tmp/google-chrome-stable.deb libegl1 libgles2 \
        fonts-dejavu-core fonts-liberation2 fonts-noto-core fonts-noto-color-emoji fonts-noto-cjk /tmp/kasmvnc.deb \
    && rm -rf /var/lib/apt/lists/* /tmp/*.deb /etc/apt/sources.list.d/google-chrome.list /etc/cron.daily/google-chrome \
    && groupadd -g 10001 browser && useradd -u 10001 -g 10001 -G ssl-cert -M -d /home/browser -s /usr/sbin/nologin browser \
    && mkdir -p /home/browser /etc/opt/chrome/policies/managed && chown 10001:10001 /home/browser
COPY browser/policy.json /etc/opt/chrome/policies/managed/display.json
COPY --chmod=0755 bench/kasmvnc/launch.sh /usr/local/bin/baseline-launch
COPY browser/launch/src/chrome-flags /usr/local/share/baseline/chrome-flags
# By name, so Docker applies its supplementary ssl-cert group (a numeric USER gets none).
USER browser
ENTRYPOINT ["/usr/local/bin/baseline-launch"]
