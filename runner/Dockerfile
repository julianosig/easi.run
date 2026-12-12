# A chat's container (docs/topology.md): a shell's usual tools, for what its program runs, the terminal and the forwarder,
# the empty home an account's volume takes its ownership from, and the empty folder a session's takes its own from. No program of any vendor: each comes from its vendor's
# installer, into the account's home, on first use. install.sh builds this on the server it installs, from Debian's own
# packages, as it adds Chrome to the browser image: easi.run publishes no image of it.
FROM docker.io/library/debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
# Debian's image can trail its security updates by weeks: its own packages are upgraded with the ones added.
RUN apt-get update --error-on=any && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y --no-install-recommends \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        bash ca-certificates curl findutils git perl procps ripgrep socat tmux util-linux \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /home/runner/work /run/chat/proxy /run/chat/mcp /run/chat/work /run/chat/home /run/chat/chats \
        /run/chat/others /etc/runner \
    && chown 10007:10007 /home/runner /home/runner/work /run/chat/work /run/chat/chats
COPY --chmod=0755 start /usr/local/bin/runner-start
COPY --chmod=0755 attach /usr/local/bin/runner-attach
COPY --chmod=0755 chat /usr/local/bin/runner-chat
COPY --chmod=0755 mcp /usr/local/bin/runner-mcp
COPY --chmod=0755 history /usr/local/bin/runner-history
COPY --chmod=0755 settle /usr/local/bin/runner-settle
COPY --chmod=0755 lean /usr/local/bin/runner-lean
COPY --chmod=0755 usage /usr/local/bin/runner-usage
COPY --chmod=0755 say /usr/local/bin/runner-say
COPY --chmod=0755 send /usr/local/bin/runner-send
COPY --chmod=0755 receive /usr/local/bin/runner-receive
COPY --chmod=0755 space /usr/local/bin/easi-space
COPY claude-mcp.json tmux.conf /etc/runner/
COPY codex.toml /etc/codex/config.toml
USER 10007:10007
ENTRYPOINT ["/usr/local/bin/runner-start"]
