cmake_minimum_required(VERSION 3.24)
project(freedom-dive-omni LANGUAGES CXX)

if(NOT LLAMA_ROOT)
    set(LLAMA_ROOT "$ENV{HOME}/.local/share/freedom-dive/llama.cpp")
    if(NOT IS_DIRECTORY "${LLAMA_ROOT}" AND IS_DIRECTORY "$ENV{HOME}/.unsloth/llama.cpp")
        set(LLAMA_ROOT "$ENV{HOME}/.unsloth/llama.cpp")
    endif()
endif()
set(LLAMA_BIN "${LLAMA_ROOT}/build/bin")
find_package(Threads REQUIRED)

add_executable(freedom-dive-omni omni_live.cpp)
target_compile_features(freedom-dive-omni PRIVATE cxx_std_17)
target_compile_options(freedom-dive-omni PRIVATE -Wall -Wextra)
target_include_directories(freedom-dive-omni SYSTEM PRIVATE
    "${LLAMA_ROOT}/include" "${LLAMA_ROOT}/ggml/include" "${LLAMA_ROOT}/common"
    "${LLAMA_ROOT}/tools/mtmd" "${LLAMA_ROOT}/vendor" "${LLAMA_ROOT}/src")
target_link_libraries(freedom-dive-omni PRIVATE Threads::Threads ${CMAKE_DL_LIBS})
set(LLAMA_LIB_DIRS
    "${LLAMA_BIN}"
    "${LLAMA_ROOT}/build/common"
    "${LLAMA_ROOT}/build/tools/mtmd"
    "${LLAMA_ROOT}/build/src"
    "${LLAMA_ROOT}/build/ggml/src")
foreach(lib mtmd llama ggml ggml-base)
    find_library(${lib}_path NAMES "${lib}" PATHS ${LLAMA_LIB_DIRS} NO_DEFAULT_PATH NO_CACHE REQUIRED)
    target_link_libraries(freedom-dive-omni PRIVATE "${${lib}_path}")
endforeach()
find_library(llama_common_path NAMES llama-common common PATHS ${LLAMA_LIB_DIRS} NO_DEFAULT_PATH NO_CACHE REQUIRED)
target_link_libraries(freedom-dive-omni PRIVATE "${llama_common_path}")

# ROCm backends are loaded at runtime and need the same search path for their dependencies.
target_link_options(freedom-dive-omni PRIVATE -Wl,--disable-new-dtags)
file(RELATIVE_PATH llama_relative "${CMAKE_INSTALL_PREFIX}/bin" "${LLAMA_BIN}")
if(NOT CMAKE_RUNTIME_OUTPUT_DIRECTORY)
    set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}")
endif()
file(RELATIVE_PATH build_relative "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}" "${LLAMA_BIN}")
# Keep CMake from appending the absolute link directories after the relative path.
list(APPEND CMAKE_PLATFORM_IMPLICIT_LINK_DIRECTORIES ${LLAMA_LIB_DIRS})
target_compile_options(freedom-dive-omni PRIVATE "-ffile-prefix-map=$ENV{HOME}=/build")
set_target_properties(freedom-dive-omni PROPERTIES
    BUILD_RPATH "$ORIGIN/${build_relative};/opt/rocm/lib"
    INSTALL_RPATH "$ORIGIN/../lib/freedom-dive;$ORIGIN/${llama_relative};/opt/rocm/lib")
install(TARGETS freedom-dive-omni RUNTIME DESTINATION bin)
