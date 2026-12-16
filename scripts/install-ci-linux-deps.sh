#!/usr/bin/env bash
set -euo pipefail

rewrite_ci_mirrors() {
  local apt_directory="$1" source_file
  for source_file in "$apt_directory/sources.list" "$apt_directory/sources.list.d/ubuntu.sources" \
    "$apt_directory/apt-mirrors.txt" "$apt_directory/apt-security-mirrors.txt"; do
    if [[ -f "$source_file" ]]; then
      sudo -n sed -i 's|http://azure\.archive\.ubuntu\.com/ubuntu|https://archive.ubuntu.com/ubuntu|g' "$source_file"
    fi
  done
}

# Some hosted runners boot with an empty ubuntu.sources, which leaves apt with
# no Ubuntu archive (actions/runner-images#15501).
restore_empty_ubuntu_sources() {
  local sources="$1/sources.list.d/ubuntu.sources" codename
  [[ -f "$sources" && ! -s "$sources" ]] || return 0
  codename=$(sed -n 's/^VERSION_CODENAME=//p' "$2")
  sudo -n tee "$sources" >/dev/null <<EOF
Types: deb
URIs: https://archive.ubuntu.com/ubuntu
Suites: $codename $codename-updates $codename-backports
Components: main universe restricted multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: https://security.ubuntu.com/ubuntu
Suites: $codename-security
Components: main universe restricted multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
}

install_ci_packages() {
  local sources="$1/sources.list.d/ubuntu.sources"
  shift
  local apt_options=(-o Acquire::Retries=2 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30 -o DPkg::Lock::Timeout=60)
  # All CI packages come from Ubuntu. Leave unrelated runner feeds and their indexes alone.
  if [[ -s "$sources" ]]; then
    apt_options+=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=- -o APT::Get::List-Cleanup=false)
  fi
  sudo -n env DEBIAN_FRONTEND=noninteractive apt-get "${apt_options[@]}" update
  sudo -n env DEBIAN_FRONTEND=noninteractive apt-get "${apt_options[@]}" install --no-install-recommends -y -- "$@"
}

main() {
  if [[ $# -eq 0 ]]; then
    printf '%s\n' 'Usage: install-ci-linux-deps.sh PACKAGE...' >&2
    return 64
  fi
  # Hosted images use both direct sources and mirror+file lists.
  restore_empty_ubuntu_sources /etc/apt /etc/os-release
  rewrite_ci_mirrors /etc/apt
  install_ci_packages /etc/apt "$@"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  main "$@"
fi
