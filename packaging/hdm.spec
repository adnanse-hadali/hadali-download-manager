# Packs the finished program. Used by packaging/rpm.sh
Name:           hadali-download-manager
Version:        %{version}
Release:        1
Summary:        Download manager with browser link, videos and YouTube playlists
License:        GPL-3.0-only
ExclusiveArch:  x86_64
Requires:       /usr/bin/ffmpeg
Obsoletes:      grab-downloader < 0.3
%global debug_package %{nil}
# The files are finished. Fedora's helpers shall not change them or link equal ones together.
%global __os_install_post %{nil}
%global extension gkgniefgipdjpaodpgjdinljmfolnikg
# The id of the edition in the Chrome Web Store
%global store pegjocdijepcfafmfhkimdcbgmmogefh

%description
Loads files over several connections, takes downloads over from the browser and saves videos and whole YouTube playlists.
Brings its browser extension along: Helium, Chromium, Chrome and Edge install it by themselves at their next start.

%install
install -Dm644 %{source}/LICENSE %{buildroot}%{_datadir}/licenses/%{name}/LICENSE
install -Dm755 %{source}/target/x86_64-unknown-linux-gnu/release/hdm %{buildroot}%{_bindir}/hdm
install -Dm644 %{source}/packaging/hadali.hdm.desktop %{buildroot}%{_datadir}/applications/hadali.hdm.desktop
install -Dm644 %{source}/crates/app/ui/icon.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/hadali.hdm.png
install -Dm644 %{source}/crates/app/ui/logo.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/hadali.hdm.svg
install -Dm644 %{source}/packaging/hdm.crx %{buildroot}%{_datadir}/hdm/hdm.crx
cp -r %{source}/target/extension %{buildroot}%{_datadir}/hdm/extension
install -Dm644 %{source}/dist/firefox/hdm-firefox.xpi %{buildroot}%{_datadir}/hdm/firefox/hdm-firefox.xpi
mkdir -p %{buildroot}%{_libdir}/mozilla/native-messaging-hosts
echo '{"name":"hadali.hdm.helper","description":"Hadali Download Manager","path":"%{_bindir}/hdm","type":"stdio","allowed_extensions":["hdm@hadali"]}' > %{buildroot}%{_libdir}/mozilla/native-messaging-hosts/hadali.hdm.helper.json
for folder in chromium google-chrome microsoft-edge; do
  mkdir -p %{buildroot}%{_datadir}/$folder/extensions
  echo '{"external_crx":"%{_datadir}/hdm/hdm.crx","external_version":"%{version}"}' > %{buildroot}%{_datadir}/$folder/extensions/%{extension}.json
done
for folder in chromium opt/chrome opt/edge; do
  mkdir -p %{buildroot}%{_sysconfdir}/$folder/native-messaging-hosts
  echo '{"name":"hadali.hdm.helper","description":"Hadali Download Manager","path":"%{_bindir}/hdm","type":"stdio","allowed_origins":["chrome-extension://%{extension}/","chrome-extension://%{store}/"]}' > %{buildroot}%{_sysconfdir}/$folder/native-messaging-hosts/hadali.hdm.helper.json
done

%files
%license %{_datadir}/licenses/%{name}/LICENSE
%{_bindir}/hdm
%{_datadir}/applications/hadali.hdm.desktop
%{_datadir}/icons/hicolor/128x128/apps/hadali.hdm.png
%{_datadir}/icons/hicolor/scalable/apps/hadali.hdm.svg
%{_datadir}/hdm
%{_datadir}/*/extensions/%{extension}.json
%{_libdir}/mozilla/native-messaging-hosts/hadali.hdm.helper.json
%{_sysconfdir}/chromium/native-messaging-hosts/hadali.hdm.helper.json
%{_sysconfdir}/opt/*/native-messaging-hosts/hadali.hdm.helper.json
