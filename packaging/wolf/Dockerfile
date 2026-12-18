# Build from the repository root after tools/fetch-whdload.sh and
# cargo build --release --locked --bin copperline.
# Use Wolf's base-app:fedora entrypoint to set up the session user and devices.
FROM ghcr.io/games-on-whales/base-app@sha256:5720379cbb0bd503d53e2501b09b209fb2c5ced2bc3024b5a512f090dde47631

# Wolf passes a PulseAudio server and sink. The stock image's ALSA default
# connects to a local PipeWire server instead.
RUN dnf -y --setopt=install_weak_deps=False install alsa-plugins-pulseaudio && dnf clean all

# COPY keeps the checkout's file modes, and the app runs as an unprivileged
# user. Set the modes here so that the builder's umask does not matter.
COPY --chmod=644 packaging/wolf/asound.conf /etc/asound.conf
COPY --chmod=755 target/release/copperline /usr/bin/copperline
COPY --chmod=755 packaging/wolf/startup-app.sh /opt/gow/startup-app.sh
COPY --chmod=644 LICENSE /usr/share/licenses/copperline/LICENSE

# The same bundled ROM sets as packaging/appimage/build-appimage.sh. Keep
# Dockerfile.dockerignore in step: it lists each file let into the context.
COPY assets/aros/ /usr/share/copperline/aros/
COPY assets/fmv/ /usr/share/copperline/fmv/
COPY assets/a4091/ /usr/share/copperline/a4091/
COPY assets/a2091/ /usr/share/copperline/a2091/
COPY assets/lide/ /usr/share/copperline/lide/
COPY assets/hrtmon/ /usr/share/copperline/hrtmon/
COPY assets/whdboot/ /usr/share/copperline/whdboot/
COPY assets/egui/THIRD_PARTY_FONTS.txt /usr/share/copperline/
COPY packaging/wolf/copperline.toml /usr/share/copperline/copperline.toml
RUN chmod -R a+rX /usr/share/copperline && copperline --version
