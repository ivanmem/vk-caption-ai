import type { PhotoTask } from '@/stores/app';
import { isAbortError, makeAbortError } from '@/utils/abort';

/**
 * Заранее готовит описания для следующих фото, пока пользователь думает над текущим.
 * Задачи выстроены в цепочку: провайдер получает запросы по одному и не делит видеокарту.
 */
export function useCaptionPrefetch(produce: (photo: PhotoTask) => Promise<string>) {
  const cache = new Map<number, Promise<string>>();
  let queue: Promise<unknown> = Promise.resolve();
  // Каждый clear() переключает поколение: задачи, ждавшие в цепочке, увидят это
  // и не будут дёргать модель после остановки
  let generation = 0;

  return { schedule, take, clear };

  function schedule(photos: PhotoTask[]): void {
    for (const photo of photos) {
      if (cache.has(photo.id)) {
        continue;
      }

      console.log(`[Prefetch] В очередь фото ${photo.id}`);
      const gen = generation;
      const task = queue.then(() => {
        if (gen !== generation) {
          throw makeAbortError();
        }

        return produce(photo);
      });
      queue = task.catch((err) => {
        if (!isAbortError(err)) {
          console.warn(`[Prefetch] Не удалось подготовить описание для фото ${photo.id}`, err);
        }
      });
      cache.set(photo.id, task);
    }
  }

  // Готовое описание забирается один раз: дальше фото обрабатывается обычным путём
  function take(photo: PhotoTask): Promise<string> | undefined {
    const task = cache.get(photo.id);
    cache.delete(photo.id);

    return task;
  }

  // Цепочку не трогаем: уже запущенный запрос продолжает выполняться, и новые задачи
  // должны встать за ним, иначе провайдер получит два запроса разом
  function clear(): void {
    generation += 1;
    cache.clear();
  }
}
