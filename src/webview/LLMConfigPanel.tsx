import React from 'react';
import type { Colors } from './types';
import { t } from './i18n';
import { uiFontSizePx } from './fontSize';
import { thinkingEffortOptionsForModel } from '../shared/llm/thinkingEffort';
import { THINKING_EFFORT_LABEL_KEYS } from './thinkingEffortLabels';
import { ThinkingAnimation } from './ThinkingAnimation';
import { ThinkingFrames } from './ThinkingFrames';
import { Icon } from './Icon';
import { ApiTypeSelect } from './components/ApiTypeSelect';
import { getInputStyle } from './components/inputStyle';
import { providerKeyOf } from './llmConfigDrafts';
import { useLLMConfigPanel, type LLMConfigPanelProps } from './hooks/useLLMConfigPanel';

const SectionGroup = ({
  title,
  children,
  colors,
}: {
  title: string;
  children: React.ReactNode;
  colors: Colors;
}) => {
  return (
    <div
      className="mb-4 rounded-lg border p-4"
      style={{ borderColor: colors.border, backgroundColor: 'transparent' }}
    >
      <div
        className="ui-fs-11 font-semibold uppercase tracking-wider mb-3"
        style={{ color: colors.textSystem }}
      >
        {title}
      </div>
      {children}
    </div>
  );
};

/** 输入框统一样式（跟随暗色/亮色主题） */

/** 通用分段选择控件 */
const SegmentControl = <T extends string>({
  segments,
  value,
  onChange,
  colors,
}: {
  segments: { key: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
  colors: Colors;
}) => {
  return (
    <div
      style={{
        display: 'flex',
        borderRadius: '6px',
        border: `1px solid ${colors.border}`,
        overflow: 'hidden',
        width: '100%',
      }}
    >
      {segments.map((seg, idx) => {
        const selected = value === seg.key;
        return (
          <button
            key={seg.key}
            type="button"
            onClick={() => onChange(seg.key)}
            style={{
              flex: 1,
              fontSize: uiFontSizePx(12),
              padding: '6px 8px',
              border: 'none',
              borderLeft: idx > 0 ? `1px solid ${colors.border}` : 'none',
              backgroundColor: selected ? colors.harness : 'transparent',
              color: selected ? '#fff' : colors.textSystem,
              cursor: 'pointer',
              transition: 'all 0.15s',
              fontWeight: selected ? 600 : 400,
              whiteSpace: 'nowrap',
            }}
          >
            {seg.label}
          </button>
        );
      })}
    </div>
  );
};


const LLMConfigPanel: React.FC<LLMConfigPanelProps> = (props) => {
  const { colors, onClose } = props;
  const {
    activeBaseURLError,
    activeDefaultModel,
    activeProvider,
    activeProviderKey,
    activeTabId,
    apiKeyError,
    apiKeyVisible,
    applyModelSettings,
    clearingAction,
    clearingSpaceDirName,
    confirmClearSpaceDirName,
    confirmRemoveSpaceDirName,
    conversationSpaces,
    conversationSpacesError,
    conversationSpacesLoading,
    defaultAgentMode,
    fetchModelsError,
    fetchingProviderId,
    fontSize,
    formatBytes,
    handleAddModel,
    handleAddProvider,
    handleApiKeyChange,
    handleBaseURLChange,
    handleConfirmClearConversationSpace,
    handleConfirmClearMissingSpaces,
    handleConfirmPendingActions,
    handleConfirmRemoveConversationSpace,
    handleFetchModels,
    handleModelApiTypeChange,
    handleModelChange,
    handleRefreshConversationSpaces,
    handleRemoveModel,
    handleRemoveProvider,
    handleRequestClose,
    handleSave,
    handleSetDefaultModel,
    handleSkipDetectApiType,
    handleUseProvider,
    inputStyle,
    isDark,
    language,
    mcpServers,
    missingSpacesPrompt,
    modelError,
    modelSettings,
    openModelSettings,
    pendingDetection,
    pendingUseProviderKey,
    providers,
    resetFetchState,
    saving,
    setActiveTabId,
    setApiKeyError,
    setApiKeyVisible,
    setBaseURLError,
    setConfirmClearSpaceDirName,
    setConfirmRemoveSpaceDirName,
    setDefaultAgentMode,
    setFontSize,
    setLanguage,
    setMcpServers,
    setMissingSpacesPrompt,
    setModelError,
    setModelSettings,
    setShowDiscardConfirm,
    setThinkingAnimation,
    setThinkingEffort,
    setWebSearch,
    showDiscardConfirm,
    thinkingAnimation,
    thinkingEffort,
    togglePendingDetectApiType,
    togglePendingFetchContext,
    webSearch,
  } = useLLMConfigPanel(props);

  return (
    <div
      style={{
        position: 'absolute',
        inset: 0,
        zIndex: 100,
        display: 'flex',
        flexDirection: 'column',
        // 内容列居中：窗口比主输入框宽时，设置页两侧留白，不再被拉宽
        alignItems: 'center',
        backgroundColor: colors.bg,
      }}
    >
      {/* 限宽内容列：与主输入框同宽（680px），再宽时居中 */}
      <div
        style={{
          width: '100%',
          maxWidth: '680px',
          flex: '1 1 auto',
          minHeight: 0,
          display: 'flex',
          flexDirection: 'column',
        }}
      >
      {/* Header */}
      <div
        className="px-4 py-3 border-b flex items-center justify-between"
        style={{ borderColor: colors.border, backgroundColor: 'transparent' }}
      >
        <h1 className="ui-fs-13 font-semibold" style={{ color: colors.textPrimary }}>
          {t('llmConfig.title')}
        </h1>
        <button
          onClick={handleRequestClose}
          className="w-6 h-6 rounded flex items-center justify-center transition-colors hover:bg-white/10"
          style={{ color: colors.textSystem }}
          title={t('llmConfig.close')}
        >
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
            <path d="M4 4L12 12M12 4L4 12" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          </svg>
        </button>
      </div>

      {/* Content */}
      <div className="flex-1 px-4 py-4 overflow-y-auto" style={{ backgroundColor: 'transparent' }}>
        {/* ── 分组一：API 连接配置 ── */}
        <SectionGroup title={t('llmConfig.sectionConnection')} colors={colors}>
          {/* Provider tabs */}
          <div
            className="mb-3"
            style={{
              borderBottom: `1px solid ${colors.border}`,
              overflowX: 'auto',
              overflowY: 'hidden',
            }}
          >
            <div
              className="flex"
              style={{
                width: 'fit-content',
                border: `1px solid ${colors.border}`,
                borderBottom: 'none',
                borderRadius: '4px 4px 0 0',
              }}
            >
            {providers.map((p, idx) => {
              const key = providerKeyOf(p.baseURL);
              // 同一地址的后续草稿视为重复项：重复项不复用原 provider 的标题和默认标记
              const isDuplicateTab = !!key
                && providers.findIndex((candidate) => providerKeyOf(candidate.baseURL) === key) !== idx;
              const label = key && !isDuplicateTab ? key : t('llmConfig.newProvider');
              const isActiveTab = p.id === activeTabId;
              const isPendingUse = !!key && key === pendingUseProviderKey;
              const hasPendingUse = !!pendingUseProviderKey;
              // 同一 key 只在第一个草稿上显示默认/待使用标记，避免重复项继承标记
              const isDotTarget = !!key && !isDuplicateTab
                && (hasPendingUse ? isPendingUse : key === activeProviderKey);
              return (
                <div
                  key={p.id}
                  className="group flex items-center shrink-0"
                  style={{
                    borderLeft: idx > 0 ? `1px solid ${colors.border}` : 'none',
                    backgroundColor: isActiveTab ? (isDark ? 'rgba(99, 102, 241, 0.15)' : 'rgba(99, 102, 241, 0.08)') : 'transparent',
                  }}
                >
                  <button
                    type="button"
                    onClick={() => { setActiveTabId(p.id); setApiKeyError(null); setBaseURLError(null); resetFetchState(); setModelError(null); }}
                    onDoubleClick={() => handleUseProvider(p)}
                    title={t('llmConfig.useThisProviderHint')}
                    style={{
                      padding: '8px 4px 8px 14px',
                      fontSize: uiFontSizePx(12),
                      border: 'none',
                      background: 'transparent',
                      color: isActiveTab ? colors.textPrimary : colors.textSystem,
                      fontWeight: 400,
                      cursor: 'pointer',
                      outline: 'none',
                      whiteSpace: 'nowrap',
                      display: 'inline-flex',
                      alignItems: 'center',
                      gap: 4,
                      userSelect: 'none',
                      WebkitUserSelect: 'none',
                    }}
                  >
                    {isDotTarget && (
                      <span
                        title={isPendingUse
                          ? t('llmConfig.useThisProviderSelected')
                          : t('llmConfig.providerInUse')}
                        style={{ color: colors.success, fontSize: uiFontSizePx(14), lineHeight: 1 }}
                      >
                        ●
                      </span>
                    )}
                    <span>{label}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => handleRemoveProvider(p.id)}
                    title={t('llmConfig.removeProvider')}
                    className={isActiveTab
                      ? 'opacity-50 hover:opacity-100 transition-opacity'
                      : 'opacity-0 group-hover:opacity-100 transition-opacity'}
                    style={{
                      padding: '8px 14px 8px 2px',
                      fontSize: uiFontSizePx(12),
                      border: 'none',
                      background: 'transparent',
                      color: colors.textSystem,
                      cursor: 'pointer',
                      outline: 'none',
                      lineHeight: 1,
                    }}
                  >
                    ×
                  </button>
                </div>
              );
            })}
            <button
              type="button"
              onClick={handleAddProvider}
              title={t('llmConfig.addProvider')}
              className="bg-transparent hover:bg-white/10 transition-colors shrink-0"
              style={{
                padding: '8px 12px',
                fontSize: uiFontSizePx(12),
                border: 'none',
                borderLeft: providers.length > 0 ? `1px solid ${colors.border}` : 'none',
                color: colors.harness,
                cursor: 'pointer',
                outline: 'none',
                whiteSpace: 'nowrap',
              }}
            >
              + {t('llmConfig.addProvider')}
            </button>
            </div>
          </div>

          {/* 服务商名称操作说明 */}
          <div className="ui-fs-11 mt-1 mb-3" style={{ color: colors.textSystem }}>
            <strong style={{ color: colors.textPrimary, fontWeight: 700 }}>{t('llmConfig.useThisProviderHintBold')}</strong>
            {t('llmConfig.useThisProviderHintRest')}
          </div>

          {activeProvider ? (
            <>
              {/* Base URL */}
              <div className="mb-4">
                <label
                  className="block ui-fs-12 font-medium mb-1.5"
                  style={{ color: colors.textSystem }}
                >
                  {t('llmConfig.baseUrlLabel')}
                </label>
                <input
                  type="text"
                  value={activeProvider.baseURL}
                  onChange={(e) => handleBaseURLChange(e.target.value)}
                  placeholder={t('llmConfig.baseUrlPlaceholder')}
                  style={{
                    ...inputStyle,
                    borderColor: activeBaseURLError ? '#ef4444' : colors.border,
                  }}
                  onFocus={(e) => { if (!activeBaseURLError) e.target.style.borderColor = colors.harness; }}
                  onBlur={(e) => { if (!activeBaseURLError) e.target.style.borderColor = colors.border; }}
                />
                {activeBaseURLError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {activeBaseURLError}
                  </div>
                )}
                <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
                  {t('llmConfig.baseUrlHint')}
                </div>
              </div>

              {/* API Key */}
              <div className="mb-4">
                <label
                  className="block ui-fs-12 font-medium mb-1.5"
                  style={{ color: colors.textSystem }}
                >
                  API Key
                </label>
                <div className="relative">
                  <input
                    // 明文/掩码只是展示开关，value 与保存内容不受影响
                    type={apiKeyVisible ? 'text' : 'password'}
                    value={activeProvider.apiKey}
                    onChange={(e) => handleApiKeyChange(e.target.value)}
                    placeholder="sk-"
                    style={{
                      ...inputStyle,
                      // 给右侧的显示/隐藏按钮留位，避免文字被盖住
                      paddingRight: '34px',
                      borderColor: apiKeyError ? '#ef4444' : colors.border,
                    }}
                    onFocus={(e) => { if (!apiKeyError) e.target.style.borderColor = colors.harness; }}
                    onBlur={(e) => { if (!apiKeyError) e.target.style.borderColor = colors.border; }}
                  />
                  <button
                    type="button"
                    onClick={() => setApiKeyVisible((v) => !v)}
                    title={apiKeyVisible ? t('llmConfig.hideApiKey') : t('llmConfig.showApiKey')}
                    aria-label={apiKeyVisible ? t('llmConfig.hideApiKey') : t('llmConfig.showApiKey')}
                    style={{
                      position: 'absolute',
                      top: 0,
                      right: 0,
                      height: '100%',
                      width: '32px',
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'center',
                      background: 'transparent',
                      border: 'none',
                      padding: 0,
                      cursor: 'pointer',
                      color: colors.textSystem,
                    }}
                  >
                    {apiKeyVisible ? <Icon name="eye-off" size={14} /> : <Icon name="eye" size={14} />}
                  </button>
                </div>
                {apiKeyError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {apiKeyError}
                  </div>
                )}
                <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
                  {t('llmConfig.obtainKey')}
                </div>
              </div>

              {/* 模型列表 */}
              <div className="mb-4">
                <div className="flex items-center justify-between mb-1.5">
                  <label
                    className="block ui-fs-12 font-medium"
                    style={{ color: colors.textSystem }}
                  >
                    {t('llmConfig.modelsLabel')}
                  </label>
                  <button
                    type="button"
                    onClick={handleFetchModels}
                    disabled={fetchingProviderId !== null || !activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()}
                    style={{
                      padding: '5px 10px',
                      borderRadius: '6px',
                      border: `1px solid ${colors.harness}`,
                      backgroundColor: 'transparent',
                      color: colors.harness,
                      fontSize: uiFontSizePx(11),
                      cursor: (fetchingProviderId !== null || !activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()) ? 'not-allowed' : 'pointer',
                      opacity: (fetchingProviderId !== null || !activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()) ? 0.6 : 1,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {fetchingProviderId === activeProvider?.id
                      ? t('llmConfig.fetchModelsLoading')
                      : t('llmConfig.fetchModels')}
                  </button>
                </div>
                <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                  <div
                    style={{
                      display: 'flex',
                      flexDirection: 'column',
                      gap: 6,
                      maxHeight: 220,
                      overflowY: 'auto',
                    }}
                  >
                    {activeProvider.models.map((model, index) => {
                      const modelName = model.name;
                      const isDefault = !!modelName.trim() && activeProvider.defaultModel === modelName.trim();
                      return (
                        <div
                          key={index}
                          style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}
                        >
                          {/* 模型名：默认模型在输入框内标「(默认)」，右侧按钮负责设为默认 */}
                          <div style={{ position: 'relative', flex: '1 1 150px', minWidth: 0 }}>
                            <input
                              type="text"
                              value={modelName}
                              onChange={(e) => handleModelChange(index, e.target.value)}
                              placeholder="model-id"
                              title={modelName}
                              style={{
                                ...inputStyle,
                                paddingRight: isDefault ? 52 : 12,
                              }}
                              onFocus={(e) => { e.target.style.borderColor = colors.harness; }}
                              onBlur={(e) => { e.target.style.borderColor = colors.border; }}
                            />
                            {isDefault && (
                              <span
                                className="ui-fs-11"
                                style={{
                                  position: 'absolute',
                                  right: 8,
                                  top: '50%',
                                  transform: 'translateY(-50%)',
                                  color: colors.textSystem,
                                  pointerEvents: 'none',
                                  whiteSpace: 'nowrap',
                                }}
                              >
                                {t('llmConfig.defaultModelSuffix')}
                              </span>
                            )}
                          </div>
                          {/* 该模型的 API 协议（紧跟模型名） */}
                          <ApiTypeSelect
                            value={model.apiType}
                            providerId={activeProvider.id}
                            index={index}
                            onChange={handleModelApiTypeChange}
                            colors={colors}
                            isDark={isDark}
                          />
                          {/* 「设为默认」按钮：当前默认模型由输入框内的「(默认)」标注 */}
                          <button
                            type="button"
                            onClick={() => handleSetDefaultModel(modelName)}
                            disabled={!modelName.trim()}
                            title={t('llmConfig.setDefaultModel')}
                            style={{
                              flexShrink: 0,
                              padding: '6px 10px',
                              borderRadius: '6px',
                              border: `1px solid ${colors.border}`,
                              backgroundColor: 'transparent',
                              color: colors.textSystem,
                              fontSize: uiFontSizePx(11),
                              cursor: !modelName.trim() ? 'not-allowed' : 'pointer',
                              opacity: !modelName.trim() ? 0.5 : 1,
                              whiteSpace: 'nowrap',
                            }}
                          >
                            {t('llmConfig.setDefaultModel')}
                          </button>
                          {/* 该模型的设置弹层入口：多模态 / context / output 三项收进弹层（specs/013-model-settings-popup） */}
                          <button
                            type="button"
                            onClick={() => openModelSettings(activeProvider.id, index)}
                            title={t('llmConfig.modelSettings')}
                            aria-label={t('llmConfig.modelSettings')}
                            style={{
                              flexShrink: 0,
                              display: 'flex',
                              alignItems: 'center',
                              justifyContent: 'center',
                              padding: '5px 6px',
                              borderRadius: '6px',
                              border: 'none',
                              backgroundColor: 'transparent',
                              lineHeight: 1,
                              cursor: 'pointer',
                            }}
                          >
                            <Icon name="wrench" size={12} style={{ color: colors.textSystem }} />
                          </button>
                          {/* 删除：红色叉图标，尺寸与行内 11px 字号匹配 */}
                          <button
                            type="button"
                            onClick={() => handleRemoveModel(index)}
                            title={t('llmConfig.removeModel')}
                            aria-label={t('llmConfig.removeModel')}
                            style={{
                              flexShrink: 0,
                              display: 'flex',
                              alignItems: 'center',
                              justifyContent: 'center',
                              padding: '5px 6px',
                              borderRadius: '6px',
                              border: 'none',
                              backgroundColor: 'transparent',
                              lineHeight: 1,
                              cursor: 'pointer',
                            }}
                          >
                            <Icon name="x" size={12} style={{ color: colors.error }} />
                          </button>
                        </div>
                      );
                    })}
                  </div>
                  <button
                    type="button"
                    onClick={handleAddModel}
                    style={{
                      padding: '6px 10px',
                      fontSize: uiFontSizePx(12),
                      borderRadius: '6px',
                      border: `1px dashed ${colors.border}`,
                      backgroundColor: 'transparent',
                      color: colors.harness,
                      cursor: 'pointer',
                    }}
                  >
                    + {t('llmConfig.addModel')}
                  </button>
                </div>
                {fetchModelsError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {fetchModelsError}
                  </div>
                )}
                {modelError && (
                  <div className="ui-fs-11 mt-1" style={{ color: '#ef4444' }}>
                    {modelError}
                  </div>
                )}
                <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
                  {!activeProvider?.baseURL.trim() || !activeProvider?.apiKey.trim()
                    ? t('llmConfig.fetchModelsRequireUrlKey')
                    : t('llmConfig.modelsHint')}
                </div>
              </div>

            </>
          ) : null}
        </SectionGroup>

        {/* ── 分组二：默认设置 ── */}
        <SectionGroup title={t('llmConfig.sectionDefaults')} colors={colors}>
          {/* 默认 Thinking Effort */}
          <div className="mb-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.defaultThinkingEffortLabel')}
            </label>
            <SegmentControl
              // 选项集由默认模型名派生（qwen → xhigh 取代 max，specs/064 FR-001）
              segments={thinkingEffortOptionsForModel(activeDefaultModel).map((key) => ({
                key,
                label: t(THINKING_EFFORT_LABEL_KEYS[key]),
              }))}
              value={thinkingEffort}
              onChange={setThinkingEffort}
              colors={colors}
            />
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.defaultThinkingEffortHint')}
            </div>
          </div>

          {/* 默认询问模式 */}
          <div className="mb-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.defaultAskModeLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'manual' as const, label: t('inputArea.askModeAlways') },
                { key: 'risk' as const, label: t('inputArea.askModeCritical') },
                { key: 'auto' as const, label: t('inputArea.askModeNever') },
              ]}
              value={defaultAgentMode}
              onChange={setDefaultAgentMode}
              colors={colors}
            />
            <div className="mt-1.5 flex flex-col gap-1 ui-fs-11">
              {[
                { key: 'manual' as const, label: t('inputArea.askModeAlways'), desc: t('llmConfig.askModeAlwaysDesc') },
                { key: 'risk' as const, label: t('inputArea.askModeCritical'), desc: t('llmConfig.askModeCriticalDesc') },
                { key: 'auto' as const, label: t('inputArea.askModeNever'), desc: t('llmConfig.askModeNeverDesc') },
              ].map((m) => {
                const active = defaultAgentMode === m.key;
                return (
                  <div
                    key={m.key}
                    className="leading-snug"
                    style={{ color: active ? colors.harness : colors.textSystem }}
                  >
                    <span style={{ fontWeight: active ? 600 : 400 }}>{m.label}</span>
                    <span>{': ' + m.desc}</span>
                  </div>
                );
              })}
            </div>
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.defaultAskModeHint')}
            </div>
          </div>

          {/* Web Search（WebSearch / WebFetch 工具注入开关，对所有协议生效） */}
          <div>
            <label
              className="flex items-center gap-2"
              style={{
                fontSize: uiFontSizePx(12),
                color: colors.textSystem,
                cursor: 'pointer',
              }}
            >
              <input
                type="checkbox"
                checked={webSearch}
                onChange={(e) => setWebSearch(e.target.checked)}
                style={{ accentColor: colors.harness }}
              />
              {t('llmConfig.webSearchLabel')}
            </label>
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.webSearchHint')}
            </div>
          </div>

          {/* 默认启用的 MCP（写入全局 settings.json 的 mcp.enabled，作为新对话默认值） */}
          <div className="mt-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.mcpLabel')}
            </label>
            {mcpServers.length > 0 ? (
              <div className="flex flex-col gap-1">
                {mcpServers.map((server) => (
                  <label
                    key={server.name}
                    className="flex items-center gap-2"
                    style={{ fontSize: uiFontSizePx(12), color: colors.textSystem, cursor: 'pointer' }}
                  >
                    <input
                      type="checkbox"
                      checked={server.enabled}
                      onChange={(e) => {
                        const checked = e.target.checked;
                        setMcpServers((prev) =>
                          prev.map((s) => (s.name === server.name ? { ...s, enabled: checked } : s)),
                        );
                      }}
                      style={{ accentColor: colors.harness }}
                    />
                    {server.name}
                  </label>
                ))}
              </div>
            ) : (
              <div className="ui-fs-11" style={{ color: colors.textSystem }}>
                {t('llmConfig.mcpEmpty')}
              </div>
            )}
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.mcpHint')}
            </div>
          </div>
        </SectionGroup>

        {/* ── 分组三：界面设置 ── */}
        <SectionGroup title={t('llmConfig.sectionInterface')} colors={colors}>
          {/* 界面语言 */}
          <div>
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.languageLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'auto' as const, label: t('llmConfig.languageAuto') },
                { key: 'zh' as const, label: '中文' },
                { key: 'en' as const, label: 'English' },
              ]}
              value={language}
              onChange={setLanguage}
              colors={colors}
            />
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.languageHint')}
            </div>
          </div>

          {/* 界面字号 */}
          <div className="mt-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.fontSizeLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'medium' as const, label: t('llmConfig.fontSizeMedium') },
                { key: 'large' as const, label: t('llmConfig.fontSizeLarge') },
                { key: 'xlarge' as const, label: t('llmConfig.fontSizeXLarge') },
              ]}
              value={fontSize}
              onChange={setFontSize}
              colors={colors}
            />
            <div className="ui-fs-11 mt-1" style={{ color: colors.textSystem }}>
              {t('llmConfig.fontSizeHint')}
            </div>
          </div>

          {/* thinking 动画风格（specs/062-thinking-animation-style）*/}
          <div className="mt-4">
            <label
              className="block ui-fs-12 font-medium mb-1.5"
              style={{ color: colors.textSystem }}
            >
              {t('llmConfig.thinkingAnimationLabel')}
            </label>
            <SegmentControl
              segments={[
                { key: 'frames' as const, label: t('llmConfig.thinkingAnimationFrames') },
                { key: 'text' as const, label: t('llmConfig.thinkingAnimationText') },
              ]}
              value={thinkingAnimation}
              onChange={setThinkingAnimation}
              colors={colors}
            />
            {/* 预览两格都用**真组件**渲染（FR-004：同一份画法，不在面板里重画一份）：
                帧动画走 ThinkingFrames 的流内居中形态，文字动画沿用消息区那层
                .thinking-animation-wrapper，字号同为 uiFontSizePx(13)。
                整块 aria-hidden：ThinkingFrames 带 role="img" + aria-label="正在思考"
                ——那是消息区用来报状态的，放进面板会被读屏念成「正在思考」，而面板里
                没有任何思考在进行（AC-9）。祖先上的 aria-hidden 会带走整棵子树，
                所以不需要给组件加「预览专用」标签入参。 */}
            {/* 预览不带说明文字：两格就是两种画法本身，再写「帧动画预览 / 文字动画预览」
                只是把已经画在眼前的东西复述一遍。 */}
            <div className="thinking-preview" aria-hidden="true">
              <div className="thinking-preview-cell">
                <ThinkingFrames placement="centered" hidden={false} isDark={isDark} />
              </div>
              <div className="thinking-preview-cell">
                <div
                  className="thinking-animation-wrapper"
                  style={{ color: colors.textSystem, fontSize: uiFontSizePx(13) }}
                >
                  <ThinkingAnimation isVisible isDark mode="thinking" />
                </div>
              </div>
            </div>
          </div>
        </SectionGroup>

        {/* ── 分组四：对话空间管理 ── */}
        <SectionGroup title={t('llmConfig.sectionConversationSpace')} colors={colors}>
          <div className="flex items-center justify-between gap-2 mb-3">
            <div className="ui-fs-11 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.conversationSpaceHint')}
            </div>
            <button
              type="button"
              onClick={handleRefreshConversationSpaces}
              disabled={conversationSpacesLoading}
              style={{
                flexShrink: 0,
                padding: '5px 10px',
                borderRadius: '6px',
                border: `1px solid ${colors.harness}`,
                backgroundColor: 'transparent',
                color: colors.harness,
                fontSize: uiFontSizePx(11),
                cursor: conversationSpacesLoading ? 'not-allowed' : 'pointer',
                opacity: conversationSpacesLoading ? 0.6 : 1,
                whiteSpace: 'nowrap',
              }}
            >
              {conversationSpacesLoading ? t('llmConfig.conversationSpaceLoading') : t('llmConfig.conversationSpaceStats')}
            </button>
          </div>

          {conversationSpacesError && (
            <div className="ui-fs-11 mb-2" style={{ color: '#ef4444' }}>
              {conversationSpacesError}
            </div>
          )}

          {conversationSpaces === null ? (
            <div className="ui-fs-12" style={{ color: colors.textSystem }}>
              {t('llmConfig.conversationSpaceNoStats')}
            </div>
          ) : conversationSpaces.length === 0 ? (
            <div className="ui-fs-12" style={{ color: colors.textSystem }}>
              {t('llmConfig.conversationSpaceEmpty')}
            </div>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {conversationSpaces.map((space) => (
                <div
                  key={space.dirName}
                  style={{
                    border: `1px solid ${colors.border}`,
                    borderRadius: '6px',
                    padding: '8px 10px',
                    display: 'flex',
                    alignItems: 'center',
                    gap: 8,
                  }}
                >
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div
                      className="ui-fs-12 font-medium truncate"
                      style={{ color: colors.textPrimary }}
                      title={space.projectPath || space.dirName}
                    >
                      {space.projectPath || space.dirName}
                    </div>
                    <div className="ui-fs-11 mt-0.5" style={{ color: colors.textSystem }}>
                      {formatBytes(space.sizeBytes)}
                      {' · '}
                      {t('llmConfig.conversationSpaceFiles', { count: space.fileCount })}
                      {' · '}
                      {space.conversationCount} {t('llmConfig.conversationSpaceConversations')}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => setConfirmClearSpaceDirName(space.dirName)}
                    disabled={clearingSpaceDirName !== null}
                    style={{
                      flexShrink: 0,
                      padding: '4px 10px',
                      borderRadius: '6px',
                      border: `1px solid ${clearingSpaceDirName === space.dirName && clearingAction === 'clear' ? colors.textSystem : '#f59e0b'}`,
                      backgroundColor: 'transparent',
                      color: clearingSpaceDirName === space.dirName && clearingAction === 'clear' ? colors.textSystem : '#f59e0b',
                      fontSize: uiFontSizePx(11),
                      cursor: clearingSpaceDirName !== null ? 'not-allowed' : 'pointer',
                      opacity: clearingSpaceDirName !== null ? 0.6 : 1,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {clearingSpaceDirName === space.dirName && clearingAction === 'clear'
                      ? t('llmConfig.conversationSpaceClearing')
                      : t('llmConfig.conversationSpaceClearHistory')}
                  </button>
                  <button
                    type="button"
                    onClick={() => setConfirmRemoveSpaceDirName(space.dirName)}
                    disabled={clearingSpaceDirName !== null}
                    style={{
                      flexShrink: 0,
                      padding: '4px 10px',
                      borderRadius: '6px',
                      border: `1px solid ${clearingSpaceDirName === space.dirName && clearingAction === 'remove' ? colors.textSystem : '#ef4444'}`,
                      backgroundColor: 'transparent',
                      color: clearingSpaceDirName === space.dirName && clearingAction === 'remove' ? colors.textSystem : '#ef4444',
                      fontSize: uiFontSizePx(11),
                      cursor: clearingSpaceDirName !== null ? 'not-allowed' : 'pointer',
                      opacity: clearingSpaceDirName !== null ? 0.6 : 1,
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {clearingSpaceDirName === space.dirName && clearingAction === 'remove'
                      ? t('llmConfig.conversationSpaceClearing')
                      : t('llmConfig.conversationSpaceRemove')}
                  </button>
                </div>
              ))}
            </div>
          )}
        </SectionGroup>
      </div>

      {/* Footer */}
      <div
        className="px-4 py-3 border-t flex items-center justify-end gap-2"
        style={{ borderColor: colors.border, backgroundColor: 'transparent' }}
      >
        <button
          onClick={handleRequestClose}
          className="px-4 py-1.5 rounded ui-fs-13 transition-colors"
          style={{
            backgroundColor: 'transparent',
            color: colors.textSystem,
            border: `1px solid ${colors.border}`,
          }}
        >
          {t('llmConfig.cancel')}
        </button>
        <button
          onClick={handleSave}
          disabled={saving}
          className="px-4 py-1.5 rounded ui-fs-13 text-white transition-colors"
          style={{
            backgroundColor: saving ? colors.textSystem : colors.harness,
            opacity: saving ? 0.6 : 1,
            cursor: saving ? 'not-allowed' : 'pointer',
          }}
        >
          {saving ? t('llmConfig.saving') : t('llmConfig.save')}
        </button>
      </div>
      </div>
      {/* /限宽内容列 */}

      {/* 自动获取后的确认对话框（specs/060 FR-005）：协议探测与 context 尝试两个勾选项 */}
      {pendingDetection && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 200,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          // 点击遮罩等同于「跳过」：两个动作都不做
          onClick={handleSkipDetectApiType}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '380px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.fetchModelsDoneTitle')}
            </div>
            <div className="ui-fs-12 mb-3 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.fetchModelsDoneHint', { count: pendingDetection.models.length })}
            </div>

            {/* 勾选项一：协议探测（只对未设置协议的模型） */}
            <label
              className="ui-fs-12 mb-2 leading-snug"
              style={{
                display: 'flex',
                alignItems: 'flex-start',
                gap: '6px',
                color: pendingDetection.needDetect.length > 0 ? colors.textPrimary : colors.textSystem,
                opacity: pendingDetection.needDetect.length > 0 ? 1 : 0.6,
                cursor: pendingDetection.needDetect.length > 0 ? 'pointer' : 'not-allowed',
              }}
            >
              <input
                type="checkbox"
                checked={pendingDetection.detectApiType}
                onChange={togglePendingDetectApiType}
                disabled={pendingDetection.needDetect.length === 0}
                style={{ marginTop: '2px' }}
              />
              <span>
                {t('llmConfig.detectApiTypeOption')}
                <span style={{ display: 'block', color: colors.textSystem }}>
                  {pendingDetection.needDetect.length > 0
                    ? t('llmConfig.detectApiTypeOptionDetail', { count: pendingDetection.needDetect.length })
                    : t('llmConfig.detectApiTypeOptionNone')}
                </span>
              </span>
            </label>

            {/* 勾选项二：context 大小（对本次列表里的全部模型） */}
            <label
              className="ui-fs-12 mb-3 leading-snug"
              style={{
                display: 'flex',
                alignItems: 'flex-start',
                gap: '6px',
                color: Object.keys(pendingDetection.modelContexts).length > 0 ? colors.textPrimary : colors.textSystem,
                opacity: Object.keys(pendingDetection.modelContexts).length > 0 ? 1 : 0.6,
                cursor: Object.keys(pendingDetection.modelContexts).length > 0 ? 'pointer' : 'not-allowed',
              }}
            >
              <input
                type="checkbox"
                checked={pendingDetection.fetchContext}
                onChange={togglePendingFetchContext}
                disabled={Object.keys(pendingDetection.modelContexts).length === 0}
                style={{ marginTop: '2px' }}
              />
              <span>
                {t('llmConfig.fetchContextOption')}
                <span style={{ display: 'block', color: colors.textSystem }}>
                  {Object.keys(pendingDetection.modelContexts).length > 0
                    ? t('llmConfig.fetchContextOptionDetail', { count: Object.keys(pendingDetection.modelContexts).length })
                    : t('llmConfig.fetchContextOptionNone')}
                </span>
              </span>
            </label>

            <div className="ui-fs-12 mb-4 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.detectApiTypeWarning')}
            </div>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={handleSkipDetectApiType}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.detectApiTypeSkipBtn')}
              </button>
              <button
                type="button"
                onClick={handleConfirmPendingActions}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{
                  backgroundColor: colors.harness,
                }}
              >
                {t('llmConfig.detectApiTypeConfirmBtn')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 放弃修改确认 */}
      {showDiscardConfirm && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 200,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setShowDiscardConfirm(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '300px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.discardConfirmTitle')}
            </div>
            <div className="ui-fs-12 mb-4 leading-snug" style={{ color: colors.textSystem }}>
              {t('llmConfig.discardConfirmMessage')}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setShowDiscardConfirm(false)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.discardKeepEditing')}
              </button>
              <button
                onClick={() => {
                  setShowDiscardConfirm(false);
                  onClose();
                }}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{
                  backgroundColor: colors.harness,
                }}
              >
                {t('llmConfig.discardChanges')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 模型「设置」弹层：多模态 / context / output（specs/013-model-settings-popup）。
          点覆盖层或「取消」关闭并丢弃草稿；「应用」写回模型行草稿（保存时统一落盘） */}
      {modelSettings && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 220,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setModelSettings(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '320px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div
              className="ui-fs-13 font-semibold mb-3"
              style={{ color: colors.textPrimary, overflowWrap: 'break-word', wordBreak: 'break-word' }}
            >
              {t('llmConfig.modelSettingsTitle', { name: modelSettings.name || t('llmConfig.newModelName') })}
            </div>
            {/* 多模态开关：关闭后发送 LLM 请求时过滤全部图片 */}
            <label
              className="flex items-center gap-2 mb-3"
              title={t('llmConfig.modelMultimodalTitle')}
              style={{ cursor: 'pointer' }}
            >
              <input
                type="checkbox"
                checked={modelSettings.multimodal}
                onChange={(e) => setModelSettings((prev) => (prev ? { ...prev, multimodal: e.target.checked } : prev))}
                style={{
                  flexShrink: 0,
                  width: 14,
                  height: 14,
                  margin: 0,
                  cursor: 'pointer',
                  accentColor: colors.harness,
                }}
              />
              <span className="ui-fs-12" style={{ color: colors.textPrimary }}>
                {t('llmConfig.modelMultimodal')}
              </span>
            </label>
            {/* context / output：非空正整数 token 数（specs/061 FR-003，输入框不带 placeholder） */}
            <label className="block mb-2">
              <span className="ui-fs-11 block mb-1" style={{ color: colors.textSystem }}>
                {t('llmConfig.contextSize')}
              </span>
              <input
                type="text"
                inputMode="numeric"
                value={modelSettings.contextText}
                onChange={(e) => setModelSettings((prev) => (prev ? { ...prev, contextText: e.target.value } : prev))}
                style={{ ...getInputStyle(colors, isDark), padding: '6px 10px' }}
              />
            </label>
            <label className="block mb-2">
              <span className="ui-fs-11 block mb-1" style={{ color: colors.textSystem }}>
                {t('llmConfig.outputSize')}
              </span>
              <input
                type="text"
                inputMode="numeric"
                value={modelSettings.outputText}
                onChange={(e) => setModelSettings((prev) => (prev ? { ...prev, outputText: e.target.value } : prev))}
                style={{ ...getInputStyle(colors, isDark), padding: '6px 10px' }}
              />
            </label>
            {modelSettings.error && (
              <div className="ui-fs-11 mb-2" style={{ color: colors.error }}>
                {modelSettings.error}
              </div>
            )}
            <div className="flex justify-end gap-2 mt-2">
              <button
                onClick={() => setModelSettings(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={applyModelSettings}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{
                  backgroundColor: colors.harness,
                }}
              >
                {t('llmConfig.modelSettingsApply')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 清空对话空间确认 */}
      {confirmClearSpaceDirName && (
        <div
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 210,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setConfirmClearSpaceDirName(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '340px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.conversationSpaceClearTitle')}
            </div>
            <div
              className="ui-fs-12 mb-4 leading-snug break-all"
              style={{ color: colors.textSystem, whiteSpace: 'pre-line' }}
            >
              {t('llmConfig.conversationSpaceClearMessage', {
                path: conversationSpaces?.find((s) => s.dirName === confirmClearSpaceDirName)?.projectPath || confirmClearSpaceDirName,
              })}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setConfirmClearSpaceDirName(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={handleConfirmClearConversationSpace}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{ backgroundColor: '#f59e0b' }}
              >
                {t('llmConfig.conversationSpaceDelete')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 移除整个空间目录的确认：告知删的是对话历史 + 工作目录相关配置，不动目录本身 */}
      {confirmRemoveSpaceDirName && (
        <div
          className="fixed inset-0 z-[101]"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setConfirmRemoveSpaceDirName(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              maxWidth: '380px',
              width: 'calc(100% - 32px)',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.conversationSpaceRemoveTitle')}
            </div>
            <div
              className="ui-fs-12 mb-4 leading-snug break-all"
              style={{ color: colors.textSystem, whiteSpace: 'pre-line' }}
            >
              {t('llmConfig.conversationSpaceRemoveMessage', {
                path: conversationSpaces?.find((s) => s.dirName === confirmRemoveSpaceDirName)?.projectPath || confirmRemoveSpaceDirName,
              })}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setConfirmRemoveSpaceDirName(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={handleConfirmRemoveConversationSpace}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{ backgroundColor: '#ef4444' }}
              >
                {t('llmConfig.conversationSpaceRemove')}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 项目目录已不存在的空间：统计后提示批量清除 */}
      {missingSpacesPrompt && (
        <div
          className="fixed inset-0 z-[101]"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
          }}
          onClick={() => setMissingSpacesPrompt(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              backgroundColor: colors.bgSecondary,
              border: `1px solid ${colors.border}`,
              borderRadius: '8px',
              padding: '16px',
              // 宽度按最长路径自适应（fit-content），下限保证短列表不局促，
              // 上限 80% webview 宽：更长的路径在列表内换行（break-all）
              width: 'fit-content',
              minWidth: '380px',
              maxWidth: '80%',
              boxShadow: '0 4px 16px rgba(0, 0, 0, 0.25)',
            }}
          >
            <div className="ui-fs-13 font-semibold mb-2" style={{ color: colors.textPrimary }}>
              {t('llmConfig.conversationSpaceMissingTitle')}
            </div>
            {/* 目录多时列表自身滚动；按钮在滚动区外，始终可见可点 */}
            <div
              className="ui-fs-12 mb-4 leading-snug break-all"
              style={{
                color: colors.textSystem,
                whiteSpace: 'pre-line',
                maxHeight: '40vh',
                overflowY: 'auto',
              }}
            >
              {missingSpacesPrompt
                .map((space) => space.projectPath || space.dirName)
                .join('\n')}
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setMissingSpacesPrompt(null)}
                className="px-3 py-1.5 rounded ui-fs-12 transition-colors"
                style={{
                  backgroundColor: 'transparent',
                  color: colors.textSystem,
                  border: `1px solid ${colors.border}`,
                }}
              >
                {t('llmConfig.cancel')}
              </button>
              <button
                onClick={handleConfirmClearMissingSpaces}
                className="px-3 py-1.5 rounded ui-fs-12 text-white transition-colors"
                style={{ backgroundColor: '#ef4444' }}
              >
                {t('llmConfig.conversationSpaceDelete')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};

export default LLMConfigPanel;
