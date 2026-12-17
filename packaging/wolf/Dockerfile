# Build from the repository root after cargo build --release --locked --bin copperline.
# Use Wolf's base-app:fedora entrypoint to set up the session user and devices.
FROM ghcr.io/games-on-whales/base-app@sha256:5720379cbb0bd503d53e2501b09b209fb2c5ced2bc3024b5a512f090dde47631

# Wolf passes a PulseAudio server and sink. The stock image's ALSA default
# connects to a local PipeWire server instead.
RUN dnf -y --setopt=install_weak_deps=False install alsa-plugins-pulseaudio && dnf clean all
COPY packaging/wolf/asound.conf /etc/asound.conf
COPY target/release/copperline /usr/bin/copperline
COPY assets/aros/ /usr/share/copperline/aros/
COPY assets/egui/THIRD_PARTY_FONTS.txt /usr/share/copperline/
COPY LICENSE /usr/share/licenses/copperline/LICENSE
COPY packaging/wolf/startup-app.sh /opt/gow/startup-app.sh
COPY packaging/wolf/copperline.toml /usr/share/copperline/copperline.toml
RUN copperline --version
