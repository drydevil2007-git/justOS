# JustOS Dev Kit.
id=developer
name=JustOS Dev Kit
icon=code
summary=Git, SSH, Geany, i compilatori (C, C++, Rust, Go, Java, Python, JavaScript e altri: compila <file> li compila ed esegue) e gli strumenti da terminale (ripgrep, fd, delta, jq). In arrivo: terminale a discesa, ispettore dell'interfaccia, stato Git nelle cartelle di File e chiavi SSH nelle Impostazioni.
order=2
feature=drop-terminal
feature=inspector
feature=files-git
feature=ssh-keys
deb=git
deb=openssh-client
# The compilers that compila (/usr/bin/compila) uses; compila --list
# names the others and their packages.
deb=build-essential
deb=gdb
deb=clang
deb=rustc
deb=cargo
deb=golang-go
deb=default-jdk-headless
deb=python3
deb=nodejs
deb=ruby
deb=php-cli
deb=lua5.4
deb=gfortran
deb=nasm
store=geany
store=ripgrep
store=fd
store=delta
store=jq
