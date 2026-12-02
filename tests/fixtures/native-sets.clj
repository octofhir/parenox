(ns portable.sets)

(let [original #{nil false}
      changed (conj original
                    (do (prn :add-left) :left)
                    false
                    nil
                    (do (prn :add-right) :right)
                    :left)]
  (prn [:original (contains? original nil) (contains? original false)
        (contains? original :left) (= original #{false nil})])
  (prn [:changed (= changed #{:right nil :left false})
        (= changed (conj changed nil false :left))
        (contains? changed :right) (contains? changed true)
        (= changed [:right nil :left false])]))

(let [data '#{name (name 1) [nil false] #{:nested}}]
  (prn [:quoted (contains? data 'name) (contains? data '(name 1))
        (contains? data '(nil false)) (contains? data #{:nested})
        (contains? data :name)]))

(let [entry (find {:k 1} :k)
      original #{[1 2] {:a 1 :b 2} [:k 1] #{:x :y}}
      changed (conj original '(1 2) {:b 2 :a 1} entry #{:y :x})]
  (prn [:structural (= original changed)
        (= original #{'(1 2) {:b 2 :a 1} entry #{:y :x}})
        (contains? original '(1 2)) (contains? original entry)
        (contains? original {:b 2 :a 1}) (contains? original #{:y :x})
        (contains? original [1 3])]))

(defn compiled [left right]
  (let [members #{left right}]
    [(contains? members left) (contains? members right)
     (contains? members :not-present) (= members #{:key false})]))

(prn [:compiled (compiled false :key) (= #{} '#{})])
