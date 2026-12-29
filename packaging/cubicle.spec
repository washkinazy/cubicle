%global cubicle_units cubicle.service cubicle-backends.target cubicle-session-policy.service cubicle-display-policy.service cubicle-notifications.service cubicle-clipboard.service cubicle-lock@.service

%global debug_package %{nil}

Name:           cubicle
# x-release-please-start-version
Version:        0.17.1
# x-release-please-end
Release:        1%{?dist}
Summary:        Modular desktop shell for Wayland
# Cubicle is MIT. The other terms cover statically linked Cargo dependencies.
License:        MIT AND Apache-2.0 AND BSD-2-Clause AND BSD-3-Clause AND ISC AND Unicode-3.0 AND Zlib
URL:            https://github.com/washkinazy/cubicle
Source0:        https://github.com/washkinazy/cubicle/archive/refs/tags/v%{version}.tar.gz#/%{name}-%{version}.tar.gz

BuildRequires:  rust
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  python3
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  systemd-rpm-macros
# Rendering tests load system fonts and the Wayland client library at runtime.
BuildRequires:  default-fonts-core-mono
BuildRequires:  default-fonts-core-sans
BuildRequires:  libwayland-client
Requires:       default-fonts-core-sans
Requires:       libwayland-client%{?_isa}
Requires:       pam
Requires:       systemd
Recommends:     default-fonts-core-mono
Recommends:     geoclue2
Recommends:     glib2
Recommends:     pipewire-utils
Recommends:     pulseaudio-utils
Provides:       bundled(crate(softbuffer)) = 0.4.8

%description
Cubicle provides a bar, notifications, on-screen controls, wallpaper,
Night Light, a lock screen, and idle management for Wayland sessions.
Workspace integration supports Umbriel, niri, and Hyprland.

%prep
%autosetup

%build
cargo build --release --locked
python3 packaging/cargo-notices.py cargo-notices

%install
install -Dm755 target/release/cubicle %{buildroot}%{_bindir}/cubicle
for unit in %{cubicle_units}; do
    install -Dm644 "packaging/$unit" "%{buildroot}%{_userunitdir}/$unit"
    sed -i 's|%%h/.local/bin/|%{_bindir}/|g' "%{buildroot}%{_userunitdir}/$unit"
done
install -Dm644 packaging/io.github.washkinazy.cubicle.desktop \
    %{buildroot}%{_datadir}/applications/io.github.washkinazy.cubicle.desktop

%check
cargo test --release --locked --offline
%{buildroot}%{_bindir}/cubicle --version | grep -Fx 'cubicle %{version}'

%post
%systemd_user_post %{cubicle_units}

%preun
%systemd_user_preun %{cubicle_units}

%postun
%systemd_user_postun %{cubicle_units}

%files
%license LICENSE vendor/softbuffer/LICENSE-MIT vendor/softbuffer/LICENSE-APACHE cargo-notices/
%doc README.md config.example.yaml wallpaper.example.yaml
%{_bindir}/cubicle
%{_userunitdir}/cubicle.service
%{_userunitdir}/cubicle-backends.target
%{_userunitdir}/cubicle-session-policy.service
%{_userunitdir}/cubicle-display-policy.service
%{_userunitdir}/cubicle-notifications.service
%{_userunitdir}/cubicle-clipboard.service
%{_userunitdir}/cubicle-lock@.service
%{_datadir}/applications/io.github.washkinazy.cubicle.desktop

%changelog
* Thu Dec 24 2026 Washkinazy <noreply@github.com> - 0.13.0-1
- Initial COPR package
