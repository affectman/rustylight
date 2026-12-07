// libc++ 20 moved std::hash for strings into an exported __hash_memory; the prebuilt Skia used by
// the Slint launcher references it, while the NDK's libc++ only has the inline hash. This is the
// same definition as upstream libc++ (src/functional.cpp), built against the NDK headers.
#include <cstddef>
#include <functional>

namespace std {
inline namespace __ndk1 {
[[gnu::visibility("hidden")]] size_t __hash_memory(const void* data, size_t size) noexcept {
    return __murmur2_or_cityhash<size_t>()(data, size);
}
}  // namespace __ndk1
}  // namespace std
