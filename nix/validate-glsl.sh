#!@shell@
# Private validation, preview and still export helper, not the wallpaper launcher.
# No desktop sockets, network, audio devices, user library, or profile.
set -eu
[ "$#" -ge 1 ] || exit 3
mode=$1
command=(@renderer@ "$mode")
shift
case "$mode" in
  --format-glsl) [ "$#" = 0 ] || exit 3 ;;
  --validate-glsl|--preview-glsl|--preview-still|--preview-live|--preview-live-glsl|--preview-live-auto-glsl) ;;
  --export-still-glsl|--export-still)
    [ "$#" -ge 2 ] || exit 3
    [[ $1 =~ ^[0-9]+$ && $2 =~ ^[0-9]+$ ]] || exit 3
    command+=("$1" "$2")
    shift 2 ;;
  *) exit 3 ;;
esac
bundle=()
if [ "$#" != 0 ]; then
  [ "$#" = 1 ] && [ "$1" = --bundle ] || exit 3
  bundle=(--bundle)
fi
device=
if [ "$mode" = --preview-live-auto-glsl ]; then
  mode=--preview-live-glsl
  for node in /dev/dri/renderD*; do
    [ -c "$node" ] && [ -r "$node" ] && [ -w "$node" ] || continue
    # Don't guess which GPU to use on multi-GPU machines.
    if [ -n "$device" ]; then device=; break; fi
    device=$node
  done
fi
if [ -n "$device" ]; then
  link="/sys/class/drm/${device##*/}"
  metadata=$(@readlink@ -e "$link") || metadata=
  case "$metadata" in
    /sys/devices/*/drm/"${device##*/}")
      read -r major_minor < "$metadata/dev" || major_minor=
      if [[ $major_minor =~ ^226:[0-9]+$ ]]; then
        gpu=${metadata%/drm/*}
        # Mesa needs the render node and its device metadata for discovery.
        # Do not expose modesetting nodes or the rest of the host sysfs.
        set -- --dev-bind "$device" "$device" \
          --ro-bind "$gpu" "$gpu" \
          --symlink "$metadata" "$link" \
          --symlink "$metadata" "/sys/dev/char/$major_minor"
        mode=--preview-live-gpu-glsl
      fi
      ;;
  esac
fi
if [ "$mode" != --preview-live-gpu-glsl ]; then
  set -- --setenv LIBGL_ALWAYS_SOFTWARE 1 --setenv GALLIUM_DRIVER llvmpipe
fi
case "$mode" in
  --preview-live-glsl|--preview-live-gpu-glsl) command=(@renderer@ "$mode") ;;
  --format-glsl) command=(@formatter@ --format /proc/self/fd/0) ;;
esac
command+=("${bundle[@]}")
exec @bwrap@ --die-with-parent --new-session --unshare-all --clearenv \
  --ro-bind /nix/store /nix/store --proc /proc --dev /dev --tmpfs /tmp --dir /run \
  --chdir / --setenv HOME /tmp --setenv TMPDIR /tmp \
  --setenv __EGL_VENDOR_LIBRARY_FILENAMES @mesaVendor@ \
  --setenv MESA_SHADER_CACHE_DISABLE true --setenv LP_NUM_THREADS 1 \
  "$@" -- "${command[@]}"
