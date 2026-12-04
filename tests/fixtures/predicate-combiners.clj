(ns predicate-combiners)

(defn fixed-predicate-first {:t/sig '[:-> #{:first-wins}]} []
  ((some-fn (fn [x] (when (= x :third) :first-wins))
            (constantly :second-would-win))
   :first :second :third))

(defn tail-argument-first {:t/sig '[:-> #{:second-wins}]} []
  ((some-fn (fn [x] (when (= x :fifth) :first-would-win))
            (fn [x] (when (= x :fourth) :second-wins)))
   :first :second :third :fourth :fifth))

(defn tail-predicate-first {:t/sig '[:-> #{:first-wins}]} []
  ((some-fn (fn [x] (when (= x :fifth) :first-wins))
            (fn [x] (when (= x :fourth) :second-would-win))
            (constantly nil)
            (constantly nil))
   :first :second :third :fourth :fifth))

(defn short-every {:t/sig '[:-> #{false}]} []
  ((every-pred (fn [x] (if (= x :fifth) (throw (ex-info "late" {})) true))
               (fn [x] (not (= x :fourth))))
   :first :second :third :fourth :fifth))

(defn throwing-every {:t/sig '[:-> #{:caught}]} []
  (try
    ((every-pred (fn [x] (if (= x :fifth) (throw (ex-info "late" {})) true))
                 (fn [x] (not (= x :fourth)))
                 (constantly true)
                 (constantly true))
     :first :second :third :fourth :fifth)
    (catch clojure.lang.ExceptionInfo _ :caught)))

(defn short-some {:t/sig '[:-> #{:hit}]} []
  ((some-fn (constantly :hit) (fn [_] (inc "unreached"))) :key))

(defn last-false {:t/sig '[:-> #{false}]} []
  ((some-fn (constantly nil) identity) nil false))

(defn many-args-miss {:t/sig '[:-> nil?]} []
  ((some-fn identity) false false false false))

(defn many-preds-miss {:t/sig '[:-> nil?]} []
  ((some-fn identity identity identity identity) false))

(defn empty-every {:t/sig '[:-> #{true}]} [] ((every-pred nil)))
(defn empty-some {:t/sig '[:-> nil?]} [] ((some-fn nil)))

(defn every-callback {:t/sig '[:-> #{true}]} []
  (every? (every-pred string? #(> (count %) 0)) ["a" "bb"]))

(defn some-callback {:t/sig '[:-> #{:hit}]} []
  (some (some-fn string? :value) [{:value :hit}]))
