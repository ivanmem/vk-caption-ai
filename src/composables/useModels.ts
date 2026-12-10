import { computed, ref, toValue, type MaybeRefOrGetter } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import type { LmProvider } from '@/stores/app';

/** Где искать список моделей: провайдер плюс адрес и токен из текущей формы настроек */
export interface ModelsTarget {
  provider: LmProvider;
  baseUrl?: string;
  token?: string;
}

/**
 * Список моделей выбранного провайдера (LM Studio или Strata) - подсказки в поле «Модель».
 * Адрес и токен Strata передаются как в форме: их могли сменить и не нажать «Сохранить».
 */
export function useModels(target: MaybeRefOrGetter<ModelsTarget>) {
  const loadingModels = ref(false);
  const availableModels = ref<string[]>([]);
  // Номер последнего запроса: ответ старого провайдера не должен перезаписать новый
  let requestSeq = 0;
  let lastProvider: LmProvider | null = null;

  const modelOptions = computed(() =>
    availableModels.value.map((m) => ({
      label: m,
      value: m,
    })),
  );

  async function handleModelsFetch(): Promise<void> {
    const current = toValue(target);

    // Список принадлежит провайдеру: при смене старый не показываем
    if (lastProvider !== null && lastProvider !== current.provider) {
      availableModels.value = [];
    }
    lastProvider = current.provider;

    const seq = ++requestSeq;
    loadingModels.value = true;

    try {
      const models = await invoke<string[]>('list_models', {
        provider: current.provider,
        baseUrl: current.baseUrl ?? null,
        token: current.token ?? null,
      });

      if (seq === requestSeq) {
        availableModels.value = models;
      }
    } catch (e) {
      if (seq === requestSeq) {
        console.warn(`Не удалось получить список моделей (${current.provider}):`, e);
      }
    } finally {
      if (seq === requestSeq) {
        loadingModels.value = false;
      }
    }
  }

  return {
    loadingModels,
    modelOptions,
    handleModelsFetch,
  };
}
