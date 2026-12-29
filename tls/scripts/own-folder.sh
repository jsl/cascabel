# Sourced by scripts that make a folder and remove it at the end. A path can name another folder by then: somebody moved
# ours away and put one in its place. So the folder is held open, and only what is in that very folder is removed.
# If it was moved, it stays where it is now, empty.
# Another folder can take the name even before ours is opened. So what was opened must be empty; if not, it is not ours, the
# script stops, and nothing in it is removed. What remains: a folder of somebody else that takes the name in that moment and is
# empty then is taken for ours, and what is put into it later is removed at the end.

# is_empty FD: the folder that FD holds open has no entry. A folder that cannot be listed is not taken for an empty one.
is_empty() { local n; n=$(find "/dev/fd/$1/" -mindepth 1 -maxdepth 1 -printf x) && [ -z "$n" ]; }

# new_folder TEMPLATE: makes a folder with mktemp; $folder is its path and $folder_fd holds it open. If it fails, the
# caller must stop, without drop_folder. "command" is for a shell in POSIX mode (POSIXLY_CORRECT is set, or bash --posix): there
# a failed redirection of a plain exec ends the script at once with 1, whatever the caller has after new_folder.
new_folder() {
    folder=$(mktemp -d "$1") && command exec {folder_fd}<"$folder/" || return 1
    is_empty "$folder_fd" || { echo "$folder was replaced before it was opened" >&2; return 1; }
}

# drop_folder FD PATH: empties the folder that FD holds open, and removes PATH if that is still the same folder, not a link to it.
drop_folder() {
    (cd -P "/dev/fd/$1" && find . -mindepth 1 -delete)
    [ -L "$2" ] || [ ! "$2" -ef "/dev/fd/$1" ] || rmdir -- "$2"
}
