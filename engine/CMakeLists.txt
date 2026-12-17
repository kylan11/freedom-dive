cmake_minimum_required(VERSION 3.24)
project(freedom-dive-omni LANGUAGES CXX)

set(LLAMA_ROOT "$ENV{HOME}/.unsloth/llama.cpp" CACHE PATH "Installed llama.cpp source and build")
set(LLAMA_BIN "${LLAMA_ROOT}/build/bin")
find_package(Threads REQUIRED)

add_executable(freedom-dive-omni omni_live.cpp)
target_compile_features(freedom-dive-omni PRIVATE cxx_std_17)
target_compile_options(freedom-dive-omni PRIVATE -Wall -Wextra)
target_compile_definitions(freedom-dive-omni PRIVATE LLAMA_BIN="${LLAMA_BIN}")
target_include_directories(freedom-dive-omni SYSTEM PRIVATE
    "${LLAMA_ROOT}/include" "${LLAMA_ROOT}/ggml/include" "${LLAMA_ROOT}/common"
    "${LLAMA_ROOT}/tools/mtmd" "${LLAMA_ROOT}/vendor" "${LLAMA_ROOT}/src")
target_link_libraries(freedom-dive-omni PRIVATE Threads::Threads)
foreach(lib mtmd llama-common llama ggml ggml-base)
    find_library(${lib}_path NAMES "${lib}" PATHS "${LLAMA_BIN}" NO_DEFAULT_PATH NO_CACHE REQUIRED)
    target_link_libraries(freedom-dive-omni PRIVATE "${${lib}_path}")
endforeach()

# ROCm backends are loaded at runtime and need the same search path for their dependencies.
target_link_options(freedom-dive-omni PRIVATE -Wl,--disable-new-dtags)
set_target_properties(freedom-dive-omni PROPERTIES
    BUILD_WITH_INSTALL_RPATH TRUE
    BUILD_RPATH "${LLAMA_BIN};/opt/rocm/lib"
    INSTALL_RPATH "${LLAMA_BIN};/opt/rocm/lib")
install(TARGETS freedom-dive-omni RUNTIME DESTINATION bin)
