add_library(PIMEInstallerHelper SHARED
    PIMEInstallerHelper.cpp
    PIMEInstallerHelper.h
    PIMEInstallerHelper.def
)

target_compile_features(PIMEInstallerHelper PRIVATE cxx_std_17)

target_include_directories(PIMEInstallerHelper PRIVATE
    ${PROJECT_SOURCE_DIR}
)

target_link_libraries(PIMEInstallerHelper PRIVATE
    libIME2_static
)
