set(shader "${CMAKE_CURRENT_SOURCE_DIR}/ggml/src/ggml-vulkan/vulkan-shaders/rte.glsl")
if(EXISTS "${shader}")
    file(READ "${shader}" content)
    if(content MATCHES "spirv_execution_mode" AND NOT content MATCHES "GGML_RTE_GLSL")
        # Some shaders include this file twice, which emits an invalid duplicate execution mode.
        file(WRITE "${shader}" "#ifndef GGML_RTE_GLSL\n#define GGML_RTE_GLSL\n${content}\n#endif\n")
    endif()
endif()
