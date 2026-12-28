{
  lib,
  stdenv,
  cmake,
  ninja,
  pkg-config,
  python3,
  openssl,
  gtest,
  libsecret,
  mpv,
  sqlite,
  qt6,
  glibcLocales,
  tzdata,
}:

stdenv.mkDerivation {
  pname = "bloom-qt-tests";
  version = lib.strings.removeSuffix "\n" (builtins.readFile ../VERSION);
  src = import ./qt-source.nix {
    inherit lib;
    includeTests = true;
  };

  nativeBuildInputs = [
    cmake
    ninja
    pkg-config
    python3
    openssl
    qt6.wrapQtAppsHook
  ];

  buildInputs = [
    gtest
    libsecret
    mpv
    sqlite
    qt6.qt5compat
    qt6.qtbase
    qt6.qtdeclarative
    qt6.qtimageformats
    qt6.qtmultimedia
    qt6.qtshadertools
    qt6.qtsvg
    qt6.qttools
    qt6.qtwayland
  ];

  cmakeFlags = [
    "-GNinja"
    (lib.cmakeBool "BUILD_TESTING" true)
    (lib.cmakeBool "BLOOM_BUNDLE_LIBMPV" false)
    (lib.cmakeBool "BLOOM_BUILD_VISUAL_TESTS" false)
  ];
  enableParallelBuilding = false;
  buildPhase = ''
    runHook preBuild
    cmake --build . --parallel "$NIX_BUILD_CORES" --target \
      BaseViewModelTest \
      LibraryCacheStoreTest \
      LibraryItemQueryTest \
      LibraryViewModelCanonicalTest \
      LoggingConfigTest \
      ConfigManagerThemeTest \
      ConnectionPersistenceTest \
      BloomProfileRepositoryTest \
      MergedCatalogPolicyTest \
      WorkspaceRoutingTest \
      ProviderTransportTest \
      SiloAuthenticationTest \
      ProviderCatalogTest \
      SiloCatalogServiceTest \
      ArtworkRefreshTest \
      ImageCacheStoreTest \
      RoundedImageTest \
      SiloPlaybackProviderTest \
      CanonicalModelsTest \
      InputBindingManagerTest \
      PlayerBackendFactoryTest \
      PlayerProcessManagerTest \
      PlaybackPolicyTest \
      ResponsiveLayoutPolicyTest \
      NavigationBarTest \
      ModalFocusGuardTest \
      UserRatingControlTest \
      ScreensaverFocusMemoryTest \
      DiscoveryListModelTest \
      PosterBadgesTest \
      SubtitleAppearanceTest \
      SubtitleAppearancePolicyTest \
      CombinedLibraryTest \
      AudioPolicyTest \
      AudioOutputServiceTest \
      LocalSeekPreviewTest \
      DisplayManagerTest \
      SubtitleSyncTest \
      PlayerControllerAutoplayContextTest \
      SubtitleSearchTest \
      ShuffleSessionTest \
      MediaSegmentProviderServiceTest \
      NextEpisodeResolverTest \
      EpisodeSelectionScriptTest \
      TrackPreferencesManagerTest \
      SimilarItemsRetryTest \
      HomeRowsAndWatchlistTest \
      PersonViewModelTest \
      WatchHistoryViewModelTest \
      CollectionViewModelsTest \
      UpcomingViewModelTest \
      TasteSeedViewModelTest \
      LibrarySectionsViewModelTest \
      ContinueWatchingViewModelTest \
      MediaRequestServiceTest \
      UpNextRecommendationsViewModelTest \
      SessionServiceTest \
      ServerDiscoveryTest \
      JellyfinQuickConnectTest \
      ContinueWatchingTest \
      HomeRecommendationsTest \
      HeroBackdropsTest \
      UpdateServiceTest
    runHook postBuild
  '';
  doCheck = true;
  LOCALE_ARCHIVE = "${glibcLocales}/lib/locale/locale-archive";
  checkPhase = ''
    runHook preCheck
    export HOME="$TMPDIR/home"
    export XDG_CACHE_HOME="$TMPDIR/cache"
    mkdir -p "$HOME" "$XDG_CACHE_HOME"
    python3 "$src/tests/contracts/provider_contracts_test.py"
    # Zone data, so tests of local days across daylight-saving changes
    # (UpcomingViewModelTest) run instead of skipping; Qt reads TZDIR.
    export TZDIR="${tzdata}/share/zoneinfo"
    export QT_QPA_PLATFORM=offscreen
    export QT_PLUGIN_PATH="${
      lib.makeSearchPath "lib/qt-6/plugins" [
        qt6.qtbase
        qt6.qtimageformats
      ]
    }''${QT_PLUGIN_PATH:+:$QT_PLUGIN_PATH}"
    # QML scene tests (NavigationBarTest, ModalFocusGuardTest, UserRatingControlTest) import QtQuick.Controls.
    export QML2_IMPORT_PATH="${qt6.qtdeclarative}/lib/qt-6/qml''${QML2_IMPORT_PATH:+:$QML2_IMPORT_PATH}"
    ctest --output-on-failure \
      --exclude-regex '^(VisualRegressionTest|SeriesDetailsCacheTest)$'
    runHook postCheck
  '';
  installPhase = ''
    touch "$out"
  '';
}
