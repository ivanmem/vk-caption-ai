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
 * Список моделей выбранного провайдера (LM Studio или Strata) — подсказки в поле «Модель».
 * Адрес и токен Strata передаются как в форме: их могли сменить и не нажать «Сохранить».
 */
export function useModels(target: MaybeRefOrGetter<ModelsTarget>) {
  const loadingModels = ref(false);
  const availableModels = ref<string[]>([]);

  const modelOptions = computed(() =>
    availableModels.value.map((m) => ({
      label: m,
      value: m,
    })),
  );

  async function handleModelsFetch(): Promise<void> {
    if (loadingModels.value) {
      return;
    }

    loadingModels.value = true;
    const current = toValue(target);

    try {
      const models = await invoke<string[]>('list_models', {
        provider: current.provider,
        baseUrl: current.baseUrl ?? null,
        token: current.token ?? null,
      });

      // Пока ждали ответ, провайдер мог смениться: списки разных провайдеров не смешиваем
      if (toValue(target).provider === current.provider) {
        availableModels.value = models;
      }
    } catch (e) {
      console.warn(`Не удалось получить список моделей (${current.provider}):`, e);
    } finally {
      loadingModels.value = false;
    }
  }

  return {
    loadingModels,
    modelOptions,
    handleModelsFetch,
  };
}
