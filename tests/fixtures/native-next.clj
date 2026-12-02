(ns portable.next)

(defn parts [xs]
  [(next xs) (second xs) (nnext xs)])

(prn [:nil (parts nil)])
(prn [:empty (parts []) (parts '())])
(prn [:single (parts [nil]) (parts '(nil))])
(prn [:two (parts [nil nil]) (parts '(nil false))])
(prn [:seq (parts (seq [1 nil 3 4])) (parts (seq '(1 nil 3 4)))])
(prn [:direct (next [nil false]) (second '(:skip :keep)) (nnext '(nil false :tail))])

(let [tail (next [10 20 30 40])]
  (prn [:visible-tail (count tail) (first tail) (= tail '(20 30 40))
        (seq tail) (reduce + tail)]))

(let [step clojure.core/next
      item clojure.core/second
      skip-two clojure.core/nnext
      traverse (fn [xs]
                 [(step xs) (item xs) (skip-two (skip-two xs))])]
  (prn [:nested (traverse (seq [0 1 nil false :last]))
        (next (nnext '(0 1 nil false :last)))
        (nnext (nnext [0 1 2]))]))
