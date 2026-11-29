(ns demo.indices
  (:require [clojure.spec.alpha :as s]))

(s/def ::row (s/tuple string? number?))
(s/def ::price number?)
(s/def ::item (s/keys :req-un [::price]))
(s/def ::items (s/coll-of ::item :kind vector?))
(s/def ::invoice (s/keys :req-un [::items]))

(defn row-price
  {:t/sig '[::row :-> number?]}
  [row]
  (let [price-index 1]
    (nth row price-index)))

(defn first-item-price
  {:t/sig '[::invoice number? :-> number?]}
  [invoice fallback]
  (let [path [:items 0 :price]]
    (get-in invoice path fallback)))

(defn first-rate
  {:t/sig '[(s/coll-of number? :kind vector?) :-> number?]}
  [rates]
  (get rates 0 0))

(defn tier-label
  {:t/sig '[(s/int-in 0 2) :-> #{:draft :published}]}
  [index]
  (nth [:draft :published] index))

(defn visible-tier-label
  {:t/sig '[boolean? any? :-> #{:draft :published :hidden}]}
  [can-publish? index]
  (let [tiers (if can-publish? [:draft :published] [:draft])]
    (if (s/int-in-range? 0 (count tiers) index)
      (nth tiers index)
      :hidden)))

(defn endpoint-label
  {:t/sig '[#{0 2} :-> #{:draft :published}]}
  [index]
  (nth [:draft :review :published] index))

(defn publication-entry
  {:t/sig '[boolean? boolean? :-> #{:draft :published :hidden}]}
  [can-publish? want-published?]
  (let [tiers (if can-publish? [:draft :published] [:draft])
        index (if want-published? 1 0)]
    (if (s/int-in-range? 0 (count tiers) index)
      (val (find tiers index))
      :hidden)))

(defn visible-tier
  {:t/sig '[boolean? (s/int-in -1 3) :-> #{:draft :published :hidden}]}
  [can-publish? index]
  (let [tiers (if can-publish? [:draft :published] [:draft])]
    (if (contains? tiers index)
      (nth tiers index)
      :hidden)))

(defn tier-or-hidden
  {:t/sig '[int? :-> #{:draft :published :hidden}]}
  [index]
  (get [:draft :published] index :hidden))
