<script setup lang="ts">
import { Plus, Braces, X } from '@lucide/vue'
import { emptyGroup } from '../../studio'
import type { Group } from '../../types'
withDefaults(defineProps<{ group: Group; label: string; hint?: string; depth?: number }>(), { depth: 1 })
</script>
<template>
  <div class="group-editor">
    <div class="row wrap">
      <h3>
        {{ label }}
        <small>{{ group.rows.length }} 项</small>
      </h3>
      <div class="actions">
        <select v-model="group.mode" :aria-label="label + '条件模式'">
          <option value="all">全部满足</option>
          <option value="any">任一满足</option>
          <option value="count">至少 N 项</option>
          <option value="score">加权评分</option>
        </select>
        <label v-if="group.mode === 'score' || group.mode === 'count'" class="inline">
          ≥
          <input type="number" v-model.number="group.threshold" aria-label="阈值" class="weight" />
        </label>
      </div>
    </div>
    <p v-if="!group.rows.length && hint" class="hint">{{ hint }}</p>
    <p v-else-if="group.mode === 'score'" class="hint">各公式数值按权重求平均，结果达到阈值时通过。</p>
    <div v-for="(row, i) in group.rows" :key="i" class="condition">
      <span class="ordinal">{{ i + 1 }}</span>
      <GroupEditor v-if="row.group" :group="row.group" :depth="depth + 1" :label="'条件组 ' + (i + 1)" />
      <input
        v-else
        v-model="row.formula"
        class="mono"
        spellcheck="false"
        :aria-label="label + '公式 ' + (i + 1)"
        placeholder="cur.fast > cur.slow"
      />
      <label class="inline" v-if="group.mode === 'score'">
        权重
        <input class="weight" type="number" min="0" v-model.number="row.weight" />
      </label>
      <button class="icon danger" :aria-label="'移除条件 ' + (i + 1)" @click="group.rows.splice(i, 1)">
        <X :size="16" />
      </button>
    </div>
    <div class="actions" v-if="group.rows.length < 12">
      <button class="link add" @click="group.rows.push({ formula: '', weight: 1 })">
        <Plus :size="15" />
        添加条件
      </button>
      <button
        v-if="depth < 5"
        class="link muted add"
        @click="group.rows.push({ group: emptyGroup(), weight: 1 })"
      >
        <Braces :size="15" />
        子条件组
      </button>
    </div>
  </div>
</template>
