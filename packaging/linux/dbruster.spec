%global debug_package %{nil}

Name:           dbruster
Version:        %{version}
Release:        1%{?dist}
Summary:        Gestor de bases de datos multi-motor
License:        MIT
URL:            https://github.com/
Source0:        dbruster
Source1:        dbruster.desktop
Source2:        icon-128.png
Source3:        icon-256.png
Source4:        icon-512.png
Source5:        LICENSE

Requires:       hicolor-icon-theme

%description
DbRuster es una aplicación de escritorio ligera escrita en Rust para
gestionar PostgreSQL, MySQL/MariaDB, SQLite, SQL Server, MongoDB y Redis
desde una única interfaz, sin JVM ni navegador.

%prep

%build

%install
install -Dm755 %{SOURCE0} %{buildroot}%{_bindir}/dbruster
install -Dm644 %{SOURCE1} %{buildroot}%{_datadir}/applications/dbruster.desktop
install -Dm644 %{SOURCE2} %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/dbruster.png
install -Dm644 %{SOURCE3} %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/dbruster.png
install -Dm644 %{SOURCE4} %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/dbruster.png
install -Dm644 %{SOURCE5} %{buildroot}%{_datadir}/licenses/dbruster/LICENSE

%files
%{_bindir}/dbruster
%{_datadir}/applications/dbruster.desktop
%{_datadir}/icons/hicolor/128x128/apps/dbruster.png
%{_datadir}/icons/hicolor/256x256/apps/dbruster.png
%{_datadir}/icons/hicolor/512x512/apps/dbruster.png
%license %{_datadir}/licenses/dbruster/LICENSE

%changelog
* Tue Dec 29 2026 Ferro contributors <maintainers@dbruster.dev> - %{version}-1
- Release %{version}
