<script setup lang="ts">
import { computed, ref } from 'vue'
import type { Strategy, Model } from '../../types'
import { api, asset, copy, notify, saveFile } from '../../api'
import { assets, loadAssets, writable } from '../../workspace'
import GroupEditor from './GroupEditor.vue'
import { Plus, X } from '@lucide/vue'
const props = defineProps<{ s: Strategy }>()
const models = computed(() => assets.value.filter((e) => e.kind === 'model' && !e.draft))
const selected = ref('')
const importFile = ref<HTMLInputElement>()
async function importModel() {
  const file = importFile.value?.files?.[0]
  if (!file) return
  importFile.value!.value = ''
  const model = JSON.parse(await file.text()) as Model
  if (!model || typeof model !== 'object') throw new Error('请选择冻结模型 JSON')
  // Bind to this strategy before replacing the current definition.
  await api('/validate', 'POST', { ...props.s, model })
  props.s.model = model
  revision.value = 0
  source.value = ''
  selected.value = ''
  notify('已导入并校验冻结模型')
}
const revision = ref(0)
const source = ref('')
async function load() {
  const entry = models.value.find((e) => e.asset === selected.value)
  if (entry) {
    const model = copy((await asset<Model>(entry)).content)
    await api('/validate', 'POST', { ...props.s, model })
    props.s.model = model
    revision.value = entry.revision
    source.value = entry.asset
  }
}
async function publish() {
  const model = props.s.model
  if (!model) return
  await api('/validate', 'POST', props.s)
  const base = source.value === model.id ? revision.value : 0
  const res = await api<{ revision: number }>('/assets/model/' + encodeURIComponent(model.id), 'PUT', {
    base,
    name: model.id,
    content: model,
  })
  source.value = model.id
  revision.value = res.revision
  await loadAssets()
  selected.value = model.id
  notify('已保存冻结模型 · v' + res.revision)
}
function toggleHedge(e: Event) {
  props.s.hedge = (e.target as HTMLInputElement).checked
  if (!props.s.hedge) props.s.risk.long_share_pct = null
}
</script>
<template>
  <section class="panel">
    <h2>多空信号</h2>
    <p>同一采样点两个方向都通过时不产生新信号。</p>
    <GroupEditor :group="s.groups.long" label="做多" hint="未设置，不触发做多。" />
    <GroupEditor :group="s.groups.short" label="做空" hint="未设置，不触发做空。" />
    <div class="fields">
      <label>
        连续确认次数
        <input v-model.number="s.confirm_samples" min="1" type="number" />
      </label>
      <label class="toggle">
        <input type="checkbox" v-model="s.first" />
        每根主周期仅首次触发
      </label>
      <label class="toggle">
        <input type="checkbox" :checked="s.hedge" @change="toggleHedge" />
        允许双向持仓
      </label>
    </div>
  </section>
  <details class="panel" :open="!!s.model">
    <summary>高级选项 · 模型评分</summary>
    <div class="row spaced">
      <h3>已训练的评分模型</h3>
      <label class="toggle">
        <input
          type="checkbox"
          :checked="!!s.model"
          @change="
            s.model = s.model
              ? null
              : {
                  id: 'linear',
                  version: 'v1',
                  bias: 0,
                  trained_until: 0,
                  logistic: false,
                  features: [{ formula: 'price', weight: 1 }],
                }
          "
        />
        启用
      </label>
    </div>
    <p>仅当公式引用 model_score 时计算。使用这种评分的策略须等训练期结束且特征可用后才能开仓。</p>
    <template v-if="s.model">
      <div class="actions wrap spaced">
        <select v-if="models.length" v-model="selected" aria-label="模型库">
          <option value="">选择工作区模型</option>
          <option v-for="m in models" :value="m.asset" :key="m.asset">
            {{ m.name }} · v{{ m.revision }}
          </option>
        </select>
        <button class="secondary small" v-if="models.length" :disabled="!selected" @click="load">
          载入模型
        </button>
        <button class="secondary small" v-if="writable" @click="publish">保存模型版本</button>
        <input type="file" ref="importFile" accept=".json" hidden @change="importModel" />
        <button class="link" @click="importFile?.click()">导入模型</button>
        <button class="link" @click="saveFile(s.model.id + '-model.json', s.model)">导出模型</button>
      </div>
      <div class="fields">
        <label>
          模型 ID
          <input v-model="s.model.id" />
        </label>
        <label>
          版本
          <input v-model="s.model.version" />
        </label>
        <label>
          训练截止（UTC 秒）
          <input v-model.number="s.model.trained_until" type="number" />
        </label>
        <label>
          偏置
          <input type="number" v-model.number="s.model.bias" />
        </label>
        <label class="toggle">
          <input type="checkbox" v-model="s.model.logistic" />
          使用 Logistic 映射
        </label>
      </div>
      <div class="condition" v-for="(f, i) in s.model.features" :key="i">
        <input v-model="f.formula" class="mono" aria-label="特征公式" />
        <label class="inline">
          权重
          <input type="number" class="weight" v-model.number="f.weight" />
        </label>
        <button class="icon" @click="s.model!.features.splice(i, 1)" aria-label="移除特征">
          <X :size="15" />
        </button>
      </div>
      <button class="link add" @click="s.model.features.push({ formula: '', weight: 1 })">
        <Plus :size="14" />
        增加特征
      </button>
    </template>
  </details>
</template>
